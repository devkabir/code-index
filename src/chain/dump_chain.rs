use super::scanner::CodebaseChainScanner;
use std::collections::VecDeque;
use std::fmt::Write as _;

#[derive(Default, Clone, Debug)]
pub struct ChainOpts {
    pub list: bool,
    pub show: Option<String>,
    pub depth: Option<usize>,
}

struct ChainWalk {
    seen: Vec<bool>,
    queue: VecDeque<(usize, usize)>,
    out: String,
    notes: Vec<String>,
}

impl CodebaseChainScanner {
    #[cfg(test)]
    pub fn dump_chain(&self, start_method: &str) -> String {
        self.dump_chain_with(start_method, &ChainOpts::default())
    }

    pub fn dump_chain_with(&self, start_method: &str, opts: &ChainOpts) -> String {
        let mut walk = ChainWalk {
            seen: vec![false; self.methods.len()],
            queue: VecDeque::new(),
            out: String::new(),
            notes: Vec::new(),
        };
        let emit_header = opts.show.is_none();

        if let Some(hook_name) = start_method.strip_prefix("hook:") {
            let Some(regs) = self.hook_index.get(&hook_name.to_lowercase()) else {
                return format!("ERROR: Hook '{hook_name}' not found.\n");
            };
            self.seed_hook_chain(hook_name, regs, &mut walk, emit_header);
        } else {
            match self.lookup(start_method).as_slice() {
                [] => {
                    let Some(regs) = self.hook_index.get(&start_method.to_lowercase()) else {
                        return format!("ERROR: Method '{start_method}' not found.\n");
                    };
                    self.seed_hook_chain(start_method, regs, &mut walk, emit_header);
                }
                [id] => {
                    walk.out.push_str(&self.inherited_note(start_method, *id));
                    walk.seen[*id] = true;
                    walk.queue.push_back((*id, 0));
                }
                ids => {
                    let list: String = ids.iter().map(|&id| format!("- {}\n", self.locate(id))).collect();
                    return format!("ERROR: Method '{start_method}' is ambiguous; use one of:\n{list}");
                }
            }
        }

        let ChainWalk { mut seen, mut queue, mut out, mut notes } = walk;
        let mut step = 1;
        let mut shown = false;
        let mut hidden = 0;
        let mut external: Vec<&str> = Vec::new();
        while let Some((id, depth)) = queue.pop_front() {
            let m = &self.methods[id];
            if opts.show.as_deref().is_none_or(|f| Self::matches_filter(&m.key, f)) {
                shown = true;
                let _ = writeln!(out, "### [{step}] {} ({}:L{}-L{})", m.key, m.file_path.display(), m.start_line, m.end_line);
                for e in &m.hook_edges {
                    let _ = writeln!(out, "- {}@{} → {}", e.hook, e.priority, self.methods[e.target].key);
                }
                if !opts.list {
                    let consts: Vec<String> = m
                        .const_refs
                        .iter()
                        .filter_map(|r| self.resolve_const_value(m.class, &r.owner, &r.name).map(|v| format!("{} = {v}", r.display)))
                        .collect();
                    if !consts.is_empty() {
                        let _ = writeln!(out, "Consts: {}", consts.join(", "));
                    }
                    out.push_str("```php\n");
                    out.push_str(m.code.trim());
                    out.push_str("\n```\n\n");
                }
            }
            step += 1;
            notes.extend(m.notes.iter().cloned());
            external.extend(m.external.iter().map(String::as_str));
            let within_depth = opts.depth.is_none_or(|max| depth < max);
            for &next in &m.edges {
                if !seen[next] {
                    seen[next] = true;
                    if within_depth {
                        queue.push_back((next, depth + 1));
                    } else {
                        hidden += 1;
                    }
                }
            }
        }

        if let Some(filter) = &opts.show {
            if !shown {
                return format!("ERROR: Method '{filter}' not in chain.\n");
            }
            return out;
        }
        // Context: a hook note is added by the hook seed and again by its owner method when both are in the chain.
        let mut once = std::collections::HashSet::new();
        notes.retain(|n| once.insert(n.clone()));
        if !opts.list && !notes.is_empty() {
            out.push_str("### Unresolved calls\n");
            for note in notes {
                let _ = writeln!(out, "- {note}");
            }
        }
        if !opts.list && !external.is_empty() {
            let mut listed = std::collections::HashSet::new();
            external.retain(|name| listed.insert(*name));
            let _ = writeln!(out, "External functions: {}", external.join(", "));
        }
        if let Some(max) = opts.depth
            && hidden > 0
        {
            let hint = if opts.list { "raise depth" } else { "raise depth or use list" };
            let _ = writeln!(out, "[+{hidden} callees below depth {max}; {hint}]");
        }
        out
    }

    fn seed_hook_chain(&self, hook_name: &str, regs: &[usize], walk: &mut ChainWalk, emit_header: bool) {
        if emit_header {
            // Context: fmt::Write for String never returns Err.
            let _ = writeln!(walk.out, "### Hook `{hook_name}`");
        }
        for &h_idx in regs {
            let h = &self.hooks[h_idx];
            match h.resolved {
                Some(target_id) => {
                    if emit_header {
                        let _ = writeln!(walk.out, "- {}@{} → {}", h.hook, h.priority, self.methods[target_id].key);
                    }
                    if !walk.seen[target_id] {
                        walk.seen[target_id] = true;
                        walk.queue.push_back((target_id, 0));
                    }
                }
                None => walk.notes.extend(h.note.iter().cloned()),
            }
        }
        if emit_header {
            walk.out.push('\n');
        }
    }
}
