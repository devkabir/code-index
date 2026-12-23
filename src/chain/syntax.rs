use tree_sitter::Node;

pub(super) fn text<'a>(node: Node, src: &'a str) -> Option<&'a str> {
    (!node.is_missing()).then(|| node.utf8_text(src.as_bytes()).ok()).flatten()
}

pub(super) fn field<'a>(node: Node, name: &str, src: &'a str) -> Option<&'a str> {
    node.child_by_field_name(name).and_then(|n| text(n, src))
}

pub(super) fn has_keyword(node: Node, keyword: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor).any(|c| !c.is_named() && c.kind().eq_ignore_ascii_case(keyword))
}

pub(super) fn unwrap_parens(mut node: Node) -> Node {
    while node.kind() == "parenthesized_expression" {
        match node.named_child(0) {
            Some(inner) => node = inner,
            None => break,
        }
    }
    node
}

pub(super) fn call_args(call_node: Node) -> Vec<Node> {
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

pub(super) fn unquote_php_string(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Some(inner) = raw.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        Some(inner.replace("\\\\", "\\").replace("\\'", "'"))
    } else {
        raw.strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .map(|inner| inner.replace("\\\\", "\\").replace("\\\"", "\""))
    }
}

pub(super) fn string_literal(node: Node, src: &str) -> Option<String> {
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

pub(super) fn class_const_parts<'a>(node: Node, src: &'a str) -> Option<(&'a str, &'a str)> {
    let node = unwrap_parens(node);
    if node.kind() != "class_constant_access_expression" {
        return None;
    }
    let cls = node.named_child(0).and_then(|n| text(n, src))?;
    let name = node
        .named_child(1)
        .or_else(|| node.child(node.child_count().saturating_sub(1)))
        .and_then(|n| text(n, src))?;
    Some((cls, name))
}
