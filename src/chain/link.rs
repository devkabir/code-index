use super::scanner::CodebaseChainScanner;
use super::syntax::unquote_php_string;
use super::types::{HookConst, HookEdge, Target};

impl CodebaseChainScanner {
    pub(super) fn link(&mut self) {
        self.reverse_edges = vec![Vec::new(); self.methods.len()];
        self.hook_callers.clear();
        for id in 0..self.methods.len() {
            let (mut edges, mut notes, mut external) = (Vec::new(), Vec::new(), Vec::new());
            let method = &self.methods[id];
            for call in &method.calls {
                match self.resolve_call(method.class, &call.target) {
                    Ok(target) => {
                        if !edges.contains(&target) {
                            edges.push(target);
                        }
                        if !self.reverse_edges[target].contains(&id) {
                            self.reverse_edges[target].push(id);
                        }
                    }
                    Err(reason) if matches!(call.target, Target::Func(_)) && reason.starts_with("unresolved:") => {
                        external.push(call.text.trim_start_matches('\\').trim_end_matches("()").to_string());
                    }
                    Err(reason) => notes.push(format!("{}:L{} `{}`: {reason}", method.file_path.display(), call.line, call.text)),
                }
            }
            self.methods[id].edges = edges;
            self.methods[id].notes = notes;
            self.methods[id].external = external;
        }

        for h_idx in 0..self.hooks.len() {
            let owner = self.hooks[h_idx].from_method;
            let owner_class = owner.and_then(|id| self.methods[id].class);
            if let Some(hc) = self.hooks[h_idx].hook_const.clone() {
                let raw_val = match hc {
                    HookConst::Class(cref) => self.resolve_const_value(owner_class, &cref.owner, &cref.name),
                    HookConst::Global(cands) => cands
                        .iter()
                        .find_map(|c| self.const_index.get(&c.to_lowercase()).and_then(|ids| ids.first()).map(|&i| self.consts[i].value.as_str())),
                };
                if let Some(unquoted) = raw_val.and_then(unquote_php_string) {
                    self.hooks[h_idx].hook = unquoted;
                }
            }
            let h = &self.hooks[h_idx];
            let resolved = self.resolve_call(owner_class, &h.target);
            self.hook_index.entry(h.hook.to_lowercase()).or_default().push(h_idx);
            if let Ok(target_id) = resolved {
                self.hook_callers.entry(target_id).or_default().push(h_idx);
                // Context: the owner only registers the callback, so the edge is forward-only; `callers` reports it through hook_callers.
                if let Some(owner_id) = owner {
                    let edge = HookEdge { hook: h.hook.clone(), priority: h.priority.clone(), target: target_id };
                    let m = &mut self.methods[owner_id];
                    if !m.edges.contains(&target_id) {
                        m.edges.push(target_id);
                    }
                    m.hook_edges.push(edge);
                }
            }
            match resolved {
                Ok(target_id) => self.hooks[h_idx].resolved = Some(target_id),
                Err(reason) => {
                    let h = &self.hooks[h_idx];
                    let note = format!("{}:L{} `{}`: {reason}", h.file_path.display(), h.line, h.raw);
                    if let Some(owner_id) = owner {
                        self.methods[owner_id].notes.push(note.clone());
                    }
                    self.hooks[h_idx].note = Some(note);
                }
            }
        }
        for ids in self.hook_index.values_mut() {
            ids.sort_by_key(|&i| self.hooks[i].priority_num);
        }
    }
}
