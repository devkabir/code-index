use super::scanner::CodebaseChainScanner;
use super::types::{ClassInfo, ReturnType, Target};

pub(super) const UNKNOWN_RECEIVER: &str = "unresolved: receiver type unknown";

pub(super) enum Found {
    Hits(Vec<usize>),
    Conflict(Vec<usize>),
}

pub(super) fn uniq(mut ids: Vec<usize>) -> Vec<usize> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

impl CodebaseChainScanner {
    fn find_prop(&self, class: &ClassInfo, prop: &str, depth: u8) -> Option<String> {
        if depth >= 32 {
            return None;
        }
        if let Some(ty) = class.props.get(prop) {
            return Some(ty.clone());
        }
        for t in &class.traits {
            for &c in self.class_index.get(&t.to_lowercase()).into_iter().flatten() {
                if let Some(ty) = self.find_prop(&self.classes[c], prop, depth + 1) {
                    return Some(ty);
                }
            }
        }
        if let Some(parent) = class.parent.as_deref() {
            for &c in self.class_index.get(&parent.to_lowercase()).into_iter().flatten() {
                if let Some(ty) = self.find_prop(&self.classes[c], prop, depth + 1) {
                    return Some(ty);
                }
            }
        }
        None
    }

    pub(super) fn resolve_call(&self, class: Option<usize>, target: &Target) -> Result<usize, String> {
        self.resolve_call_inner(class, target, 0)
    }

    fn resolve_target_class(&self, class: Option<usize>, target: &Target, depth: u8) -> Option<String> {
        if depth >= 16 {
            return None;
        }
        let callee_id = self.resolve_call_inner(class, target, depth + 1).ok()?;
        let callee = &self.methods[callee_id];
        match callee.return_type.as_ref()? {
            ReturnType::Class(c) => Some(c.clone()),
            ReturnType::SelfType => callee.class.map(|c| self.classes[c].fqn.clone()),
            // Context: `static` is the late-bound receiver class, which can be a subclass of the declaring class; `parent::` forwards the caller's class.
            ReturnType::StaticType => match target {
                Target::Class(c, _) => Some(c.clone()),
                Target::Own(_) | Target::Parent(_) => class.map(|c| self.classes[c].fqn.clone()),
                Target::Prop(p, _) => class.and_then(|c| self.find_prop(&self.classes[c], p, 0)),
                Target::CallResult(recv, _) => self.resolve_target_class(class, recv, depth + 1),
                Target::Func(_) | Target::Dynamic => None,
            }
            .or_else(|| callee.class.map(|c| self.classes[c].fqn.clone())),
            ReturnType::Parent => callee.class.and_then(|c| self.classes[c].parent.clone()),
        }
    }

    fn resolve_call_inner(&self, class_idx: Option<usize>, target: &Target, depth: u8) -> Result<usize, String> {
        let class = class_idx.map(|c| &self.classes[c]);
        let found = match target {
            Target::Own(m) => match class {
                Some(c) => self.find_in(c, m, 0),
                None => return Err("unresolved: no enclosing class".into()),
            },
            Target::Parent(m) => match class.and_then(|c| c.parent.as_deref()) {
                Some(parent) => self.find(parent, m, 0),
                None => return Err("unresolved: no parent class".into()),
            },
            Target::Class(c, m) => self.find(c, m, 0),
            Target::Prop(p, m) => match class.and_then(|c| self.find_prop(c, p, 0)) {
                Some(prop_cls) => self.find(&prop_cls, m, 0),
                None => return Err(UNKNOWN_RECEIVER.into()),
            },
            Target::CallResult(recv_call, m) => match self.resolve_target_class(class_idx, recv_call, depth) {
                Some(ret_cls) => self.find(&ret_cls, m, 0),
                None => return Err(UNKNOWN_RECEIVER.into()),
            },
            Target::Func(candidates) => Found::Hits(
                candidates
                    .iter()
                    .find_map(|c| self.function_index.get(&c.to_lowercase()))
                    .cloned()
                    .unwrap_or_default(),
            ),
            Target::Dynamic => return Err(UNKNOWN_RECEIVER.into()),
        };
        match found {
            Found::Hits(ids) if ids.len() == 1 => Ok(ids[0]),
            Found::Hits(ids) if ids.is_empty() => Err("unresolved: no matching definition".into()),
            Found::Hits(ids) => Err(format!("ambiguous: {}", self.locate_all(&ids))),
            Found::Conflict(ids) => Err(format!("trait conflict: {}", self.locate_all(&ids))),
        }
    }

    // Context: every definition of the class FQN is searched, so duplicates across files surface as ambiguous.
    fn find(&self, class: &str, method: &str, depth: u8) -> Found {
        let mut hits = Vec::new();
        if depth < 32 {
            for &c in self.class_index.get(&class.to_lowercase()).into_iter().flatten() {
                match self.find_in(&self.classes[c], method, depth + 1) {
                    Found::Hits(h) => hits.extend(h),
                    conflict => return conflict,
                }
            }
        }
        Found::Hits(uniq(hits))
    }

    // Context: PHP precedence is own method, then trait (after insteadof/as), then parent.
    pub(super) fn find_in(&self, class: &ClassInfo, method: &str, depth: u8) -> Found {
        if let Some(&id) = class.methods.get(method) {
            return Found::Hits(vec![id]);
        }
        let mut hits = Vec::new();
        for (from, original, alias) in &class.aliases {
            if alias == method {
                for t in from.as_ref().map_or(class.traits.as_slice(), std::slice::from_ref) {
                    if let Found::Hits(h) = self.find(t, original, depth) {
                        hits.extend(h);
                    }
                }
            }
        }
        if hits.is_empty() {
            for t in &class.traits {
                let lt = t.to_lowercase();
                if class.excluded.iter().any(|(et, em)| *et == lt && em == method) {
                    continue;
                }
                match self.find(t, method, depth) {
                    Found::Hits(h) => hits.extend(h),
                    conflict => return conflict,
                }
            }
        }
        let hits = uniq(hits);
        match hits.len() {
            0 => class.parent.as_deref().map_or(Found::Hits(hits), |p| self.find(p, method, depth)),
            1 => Found::Hits(hits),
            _ => Found::Conflict(hits),
        }
    }
}
