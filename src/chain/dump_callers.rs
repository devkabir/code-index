use super::resolve::UNKNOWN_RECEIVER;
use super::scanner::CodebaseChainScanner;
use std::fmt::Write as _;

impl CodebaseChainScanner {
    pub fn dump_callers(&self, target_method: &str) -> String {
        let start = match self.lookup(target_method).as_slice() {
            [] => return format!("ERROR: Method '{target_method}' not found.\n"),
            [id] => *id,
            ids => {
                let list: String = ids.iter().map(|&id| format!("- {}\n", self.locate(id))).collect();
                return format!("ERROR: Method '{target_method}' is ambiguous; use one of:\n{list}");
            }
        };

        let mut out = format!("{}### Callers of {}\n", self.inherited_note(target_method, start), self.locate(start));
        let mut seen = vec![false; self.methods.len()];
        // Context: depth-first, so each caller prints directly under the method it calls; a repeat prints once more as "(see above)".
        let mut stack = vec![(start, 0usize)];
        let mut found_any = false;
        while let Some((id, depth)) = stack.pop() {
            if depth > 0 {
                found_any = true;
                let indent = "  ".repeat(depth - 1);
                if seen[id] {
                    let _ = writeln!(out, "{indent}- {} (see above)", self.methods[id].key);
                    continue;
                }
                let _ = writeln!(out, "{indent}- {}", self.locate(id));
            }
            seen[id] = true;
            let indent = "  ".repeat(depth);
            for &h_idx in self.hook_callers.get(&id).into_iter().flatten() {
                found_any = true;
                let h = &self.hooks[h_idx];
                let via = h.from_method.map_or_else(|| format!("{}:L{}", h.file_path.display(), h.line), |m| self.locate(m));
                let _ = writeln!(out, "{indent}- {}@{} → {} (via {via})", h.hook, h.priority, self.methods[id].key);
            }
            stack.extend(self.reverse_edges[id].iter().rev().map(|&caller| (caller, depth + 1)));
        }
        let possible = self.possible_callers(start);
        if !found_any {
            out.push_str(if possible.is_empty() { "(no callers found)\n" } else { "(no confirmed callers)\n" });
        }
        out + &possible
    }

    // Context: an untyped `$x->m()` cannot be linked to a class, so it is listed for a manual check; a plain function has no `::` and no receiver.
    fn possible_callers(&self, id: usize) -> String {
        let Some((_, name)) = self.methods[id].key.rsplit_once("::") else { return String::new() };
        let suffix = format!("->{name}()").to_lowercase();
        let mut out = String::new();
        for m in &self.methods {
            for call in m.calls.iter().filter(|c| c.text.to_lowercase().ends_with(&suffix)) {
                if self.resolve_call(m.class, &call.target).is_err_and(|e| e == UNKNOWN_RECEIVER) {
                    let code = call.text.lines().next().unwrap_or("");
                    let _ = writeln!(out, "- {} ({}:L{}) `{code}`", m.key, m.file_path.display(), call.line);
                }
            }
        }
        if out.is_empty() { out } else { format!("### Possible callers: `{name}()` on a receiver of unknown type\n{out}") }
    }
}
