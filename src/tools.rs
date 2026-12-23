use crate::chain::{ChainOpts, CodebaseChainScanner};
use crate::search::{files::existing_path, query::search};
use serde_json::Value;

const DEFAULT_DEPTH: usize = 1;

pub fn search_tool(a: &Value) -> Result<String, String> {
    search(
        a["query"].as_str().unwrap_or(""),
        a["folder"].as_str().unwrap_or(""),
        a["ext"].as_str().unwrap_or(""),
        a["refs"].as_bool().unwrap_or(false),
    )
}

// Context: chain has no stored index, so each call parses every PHP file under folder.
pub fn chain_tool(tool: &str, a: &Value) -> Result<String, String> {
    let target = a["target"].as_str().unwrap_or("");
    if target.is_empty() {
        return Err("target is required".into());
    }
    let root = existing_path(a["folder"].as_str().unwrap_or(""))?;
    let mut scanner = CodebaseChainScanner::default();
    scanner.scan_dir(root);
    Ok(match tool {
        "callers" => scanner.dump_callers(target),
        "const" => scanner.dump_const(target),
        _ => {
            let list = a["list"].as_bool().unwrap_or(false);
            let show = a["show"].as_str().filter(|s| !s.is_empty()).map(String::from);
            // Context: full bodies of an unbounded chain are too large to read; list and show stay unbounded because their output is small.
            let default_depth = (!list && show.is_none()).then_some(DEFAULT_DEPTH);
            let depth = a["depth"].as_u64().map(|d| d as usize).or(default_depth);
            scanner.dump_chain_with(target, &ChainOpts { list, show, depth })
        }
    })
}
