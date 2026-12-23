use super::compact::compact_code;
use super::files::{existing_path, extension, source_files};
use super::matching::{is_def, is_ident, matching_lines};
use super::render::render_hit;
use std::{cmp::Reverse, fmt::Write as _, fs, path::Path};
use tree_sitter::Parser;

const MAX_FILES: usize = 10;

pub fn search(query: &str, folder: &str, ext: &str, refs: bool) -> Result<String, String> {
    existing_path(folder)?;
    let terms: Vec<String> = query.split(|c: char| !is_ident(c)).filter(|s| !s.is_empty()).map(str::to_lowercase).collect();
    if terms.is_empty() {
        return Ok("NO MATCHES: query has no identifier characters\n".into());
    }
    let files = source_files(Path::new("."), folder, ext)?;
    // Context: zero files searched must fail loudly; "NO MATCHES" on a folder excluded by .csignore reads as proof of absence.
    if files.is_empty() {
        return Err(format!(
            "no files searched in folder '{folder}' with ext '{ext}': .csignore excludes them, no file has that extension, or the folder is not relative to the project root"
        ));
    }
    let mut hits = Vec::new();
    for path in files {
        let Ok(src) = fs::read_to_string(&path) else { continue };
        let src = src.to_lowercase();
        if !terms.iter().all(|t| src.contains(t.as_str())) {
            continue;
        }
        let body = compact_code(&src, extension(&path));
        let lower: Vec<&str> = body.lines().collect();
        let idx = matching_lines(&lower, &terms);
        if !idx.is_empty() {
            let has_def = !refs && idx.iter().any(|&i| terms.iter().any(|t| is_def(lower[i], t)));
            hits.push((Reverse(has_def), Reverse(idx.len()), path));
        }
    }
    if hits.is_empty() {
        return Ok(format!("NO MATCHES for whole identifier(s): {}\n", terms.join(" ")));
    }
    hits.sort_unstable();

    let mut parser = Parser::new();
    parser
        .set_language(tree_sitter_php::language())
        .expect("bundled PHP grammar must match the tree-sitter ABI");
    let mut out = String::new();
    for (_, _, path) in hits.iter().take(MAX_FILES) {
        let src = fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        out.push_str(&render_hit(path, &src, &terms, refs, &mut parser));
    }
    if hits.len() > MAX_FILES {
        let _ = writeln!(out, "[showing {MAX_FILES} of {} files; narrow with folder]", hits.len());
    }
    Ok(out)
}
