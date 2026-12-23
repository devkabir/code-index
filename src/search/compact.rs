use std::fmt::Write as _;

pub(super) fn compact_code(src: &str, ext: &str) -> String {
    let slash = matches!(ext, "php" | "js" | "jsx" | "mjs" | "ts" | "tsx" | "rs" | "c" | "h" | "cpp" | "java" | "go" | "scss" | "less");
    let hash = matches!(ext, "php" | "py" | "sh" | "rb" | "yml" | "yaml" | "toml");
    let mut out = String::new();
    let mut line = Vec::new();
    let mut in_block = false;
    for (idx, raw_line) in src.lines().enumerate() {
        let b = raw_line.as_bytes();
        line.clear();
        // Context: comment markers inside quotes are code (URLs, globs, regex), so quotes are tracked per line.
        let mut quote = None;
        let mut i = 0;
        while i < b.len() {
            let next = b.get(i + 1).copied();
            if in_block {
                if b[i] == b'*' && next == Some(b'/') {
                    in_block = false;
                    i += 1;
                }
            } else if let Some(q) = quote {
                line.push(b[i]);
                if b[i] == b'\\' {
                    if let Some(n) = next {
                        line.push(n);
                        i += 1;
                    }
                } else if b[i] == q {
                    quote = None;
                }
            } else if slash && b[i] == b'/' && next == Some(b'*') {
                in_block = true;
                i += 1;
            } else if (slash && b[i] == b'/' && next == Some(b'/'))
                || (hash && b[i] == b'#' && next != Some(b'[') && (i == 0 || b[i - 1].is_ascii_whitespace()))
            {
                break;
            } else {
                if matches!(b[i], b'\'' | b'"' | b'`') {
                    quote = Some(b[i]);
                }
                line.push(b[i]);
            }
            i += 1;
        }
        let line = String::from_utf8_lossy(&line);
        let line = line.trim();
        if !line.is_empty() {
            // Context: fmt::Write for String never returns Err.
            let _ = writeln!(out, "L{}:{line}", idx + 1);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::matching::{block_end, has_word, is_def};

    #[test]
    fn compact_code_strips_comments_keeps_strings_and_finds_defs() {
        let php = "<?php\nfunction wp_logout() {\n  $u = 'https://x.com'; // c\n  # c\n  #[Attr]\n  if ($a) { $b = '/*.php'; }\n}\nwp_logout_url();\n";
        let c = compact_code(php, "php");
        assert!(c.contains("L3:$u = 'https://x.com';\n"));
        assert!(!c.contains("L4:"));
        assert!(c.contains("L5:#[Attr]") && c.contains("L6:if ($a) { $b = '/*.php'; }"));
        let lines: Vec<&str> = c.lines().collect();
        let lower = lines[1].to_lowercase();
        assert!(is_def(&lower, "wp_logout"));
        assert_eq!(block_end(&lines, 1), 6);
        assert!(!has_word("l8:wp_logout_url();", "wp_logout"));
        assert!(has_word("add_action('wp_logout', 'x')", "wp_logout"));
        assert!(compact_code("#include <x>\n", "c").contains("#include"));
    }
}
