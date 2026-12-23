use super::schema::tool_list;
use crate::tools::{chain_tool, search_tool};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn reply(id: Value, outcome: Result<Value, Value>) {
    let msg = match outcome {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err(error) => json!({ "jsonrpc": "2.0", "id": id, "error": error }),
    };
    let mut out = io::stdout().lock();
    // Context: a failed stdout write means the client is gone, so there is no one to report it to.
    let _ = writeln!(out, "{msg}").and_then(|()| out.flush());
}

pub fn run_mcp() {
    let stdin = io::stdin();
    for line in stdin.lock().lines().map_while(Result::ok) {
        let Ok(req) = serde_json::from_str::<Value>(&line) else { continue };
        let Some(id) = req.get("id").cloned() else { continue };
        let outcome = match req["method"].as_str().unwrap_or("") {
            "initialize" => Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "cs", "version": env!("CARGO_PKG_VERSION") }
            })),
            "tools/list" => Ok(json!({ "tools": tool_list() })),
            "tools/call" => {
                let a = &req["params"]["arguments"];
                let r = match req["params"]["name"].as_str().unwrap_or("") {
                    "search_code" => search_tool(a),
                    n @ ("chain" | "callers" | "const") => chain_tool(n, a),
                    n => Err(format!("unknown tool: {n}")),
                };
                Ok(match r {
                    Ok(t) => json!({ "content": [{ "type": "text", "text": t }] }),
                    Err(e) => json!({ "content": [{ "type": "text", "text": format!("ERROR: {e}") }], "isError": true }),
                })
            }
            m => Err(json!({ "code": -32601, "message": format!("Method not found: {m}") })),
        };
        reply(id, outcome);
    }
}
