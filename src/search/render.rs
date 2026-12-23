use super::compact::compact_code;
use super::files::extension;
use super::matching::{MAX_BLOCK, block_end, is_def, matching_lines};
use std::{fmt::Write as _, path::Path};
use tree_sitter::{Parser, Point, Tree};

const MAX_LINES: usize = 8;

fn enclosing_method(tree: &Tree, src: &str, line_no: usize) -> Option<String> {
    let row = line_no.checked_sub(1)?;
    let raw_line = src.lines().nth(row)?;
    let col = raw_line.len() - raw_line.trim_start().len();
    let pt = Point::new(row, col);
    let mut node = tree.root_node().descendant_for_point_range(pt, pt)?;
    let (mut class_name, mut method_name, mut func_name) = (None, None, None);
    loop {
        match node.kind() {
            "method_declaration" if method_name.is_none() => {
                method_name = node.child_by_field_name("name").and_then(|n| n.utf8_text(src.as_bytes()).ok());
            }
            "function_definition" if method_name.is_none() && func_name.is_none() => {
                func_name = node.child_by_field_name("name").and_then(|n| n.utf8_text(src.as_bytes()).ok());
            }
            "class_declaration" | "trait_declaration" | "interface_declaration" | "enum_declaration" if class_name.is_none() => {
                class_name = node.child_by_field_name("name").and_then(|n| n.utf8_text(src.as_bytes()).ok());
            }
            _ => {}
        }
        match node.parent() {
            Some(p) => node = p,
            None => break,
        }
    }
    match (class_name, method_name, func_name) {
        (Some(c), Some(m), _) => Some(format!("{c}::{m}")),
        (None, _, Some(f)) => Some(f.to_string()),
        (Some(c), None, None) => Some(c.to_string()),
        _ => None,
    }
}

fn format_hit_line(line: &str, parsed: Option<(&str, &Tree)>) -> String {
    if let Some((src, tree)) = parsed
        && let Some((tag, code)) = line.split_once(':')
        && let Some(line_no) = tag.strip_prefix('L').and_then(|n| n.parse::<usize>().ok())
        && let Some(sym) = enclosing_method(tree, src, line_no)
    {
        return format!("{tag} [{sym}]:{code}");
    }
    line.to_string()
}

pub(super) fn render_hit(path: &Path, src: &str, terms: &[String], refs: bool, parser: &mut Parser) -> String {
    let body = compact_code(src, extension(path));
    let lines: Vec<&str> = body.lines().collect();
    let lower_body = body.to_lowercase();
    let lower: Vec<&str> = lower_body.lines().collect();
    let mut out = format!("# {}\n", path.strip_prefix("./").unwrap_or(path).display());
    let (mut plain, mut covered) = (Vec::new(), 0);
    for i in matching_lines(&lower, terms) {
        if i < covered {
            continue;
        }
        // Context: refs mode prints a definition as its one signature line instead of the full block.
        if !refs && terms.iter().any(|t| is_def(lower[i], t)) {
            let end = block_end(&lines, i);
            let _ = writeln!(out, "[def]\n{}", lines[i..end].join("\n"));
            if end - i == MAX_BLOCK {
                let _ = writeln!(out, "[cut at {MAX_BLOCK} lines: Read the file for the rest]");
            }
            covered = end;
        } else {
            plain.push(lines[i]);
        }
    }
    let tree = (!plain.is_empty() && extension(path) == "php").then(|| parser.parse(src, None)).flatten();
    for l in plain.iter().take(MAX_LINES) {
        out.push_str(&format_hit_line(l, tree.as_ref().map(|t| (src, t))));
        out.push('\n');
    }
    if plain.len() > MAX_LINES {
        let _ = writeln!(out, "[+{} more lines]", plain.len() - MAX_LINES);
    }
    out
}
