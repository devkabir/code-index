pub(super) const MAX_BLOCK: usize = 80;

pub(super) fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

pub(super) fn has_word(line: &str, term: &str) -> bool {
    line.match_indices(term).any(|(i, _)| {
        !line[..i].chars().next_back().is_some_and(is_ident) && !line[i + term.len()..].chars().next().is_some_and(is_ident)
    })
}

pub(super) fn is_def(line: &str, term: &str) -> bool {
    ["function ", "function &", "class ", "interface ", "trait ", "enum ", "struct ", "fn ", "def "]
        .iter()
        .any(|kw| has_word(line, &format!("{kw}{term}")))
}

pub(super) fn block_end(lines: &[&str], start: usize) -> usize {
    let (mut depth, mut seen) = (0i32, false);
    for (n, l) in lines.iter().enumerate().skip(start).take(MAX_BLOCK) {
        depth += l.matches('{').count() as i32 - l.matches('}').count() as i32;
        seen |= l.contains('{');
        if depth <= 0 && (seen || l.ends_with(';') || n - start >= 2) {
            return n + 1;
        }
    }
    (start + MAX_BLOCK).min(lines.len())
}

// Context: every term must occur in the file as a whole identifier; lines holding all terms win over lines holding any.
pub(super) fn matching_lines(lower: &[&str], terms: &[String]) -> Vec<usize> {
    if !terms.iter().all(|t| lower.iter().any(|l| has_word(l, t))) {
        return Vec::new();
    }
    let all: Vec<usize> = (0..lower.len()).filter(|&i| terms.iter().all(|t| has_word(lower[i], t))).collect();
    if !all.is_empty() {
        return all;
    }
    (0..lower.len()).filter(|&i| terms.iter().any(|t| has_word(lower[i], t))).collect()
}
