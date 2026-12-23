use super::resolve::{Found, uniq};
use super::scanner::CodebaseChainScanner;

impl CodebaseChainScanner {
    pub(super) fn locate(&self, id: usize) -> String {
        let m = &self.methods[id];
        format!("{} ({}:L{})", m.key, m.file_path.display(), m.start_line)
    }

    pub(super) fn locate_all(&self, ids: &[usize]) -> String {
        ids.iter().map(|&id| self.locate(id)).collect::<Vec<_>>().join(", ")
    }

    // Context: exact FQN (case-insensitive, optional leading `\`) wins, then a namespace-suffix or bare method-name match, then a method the named class inherits.
    pub(super) fn lookup(&self, query: &str) -> Vec<usize> {
        let q = query.trim_start_matches('\\').to_lowercase();
        let keys: Vec<String> = self.methods.iter().map(|m| m.key.to_lowercase()).collect();
        let ids_where = |pred: &dyn Fn(&str) -> bool| -> Vec<usize> {
            keys.iter().enumerate().filter(|(_, k)| pred(k)).map(|(i, _)| i).collect()
        };
        let exact = ids_where(&|k| k == q);
        if !exact.is_empty() {
            return exact;
        }
        let (ns_suffix, method_suffix) = (format!("\\{q}"), format!("::{q}"));
        let hits = ids_where(&|k| k.ends_with(&ns_suffix) || k.ends_with(&method_suffix));
        if hits.is_empty() { self.lookup_inherited(&q) } else { hits }
    }

    // Context: `query` is lowercase; a method declared on a trait or parent resolves by the same precedence PHP uses.
    fn lookup_inherited(&self, query: &str) -> Vec<usize> {
        let Some((class, method)) = query.rsplit_once("::") else { return Vec::new() };
        let ns_suffix = format!("\\{class}");
        let mut ids = Vec::new();
        for c in &self.classes {
            let fqn = c.fqn.to_lowercase();
            if fqn == class || fqn.ends_with(&ns_suffix) {
                match self.find_in(c, method, 0) {
                    Found::Hits(found) | Found::Conflict(found) => ids.extend(found),
                }
            }
        }
        uniq(ids)
    }

    // Context: the output names the declaring class, so say why it differs from the class that was asked for.
    pub(super) fn inherited_note(&self, query: &str, id: usize) -> String {
        let key = &self.methods[id].key;
        if Self::matches_filter(key, query) { String::new() } else { format!("[{query} is declared in {key}]\n") }
    }

    pub(super) fn matches_filter(key: &str, filter: &str) -> bool {
        let k = key.to_lowercase();
        let q = filter.trim_start_matches('\\').to_lowercase();
        k == q || k.ends_with(&format!("\\{q}")) || k.ends_with(&format!("::{q}"))
    }
}
