mod cli;
mod tools;

mod search {
    mod compact;
    pub mod files;
    mod matching;
    pub mod query;
    mod render;
}

mod chain {
    mod calls;
    mod constants;
    mod declarations;
    mod declared_types;
    mod dump_callers;
    mod dump_chain;
    mod hooks;
    mod link;
    mod locals;
    mod lookup;
    mod receivers;
    mod resolve;
    mod scanner;
    mod scope;
    mod syntax;
    mod types;

    #[cfg(test)]
    mod tests;

    pub use dump_chain::ChainOpts;
    pub use scanner::CodebaseChainScanner;
}

mod mcp {
    mod schema;
    pub mod server;
}

use cli::{USAGE, parse_chain_args, parse_search_args};
use std::{env, process::ExitCode};
use tools::{chain_tool, search_tool};

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map_or("", String::as_str) {
        "" => Err(format!("missing command\n{USAGE}")),
        "--help" | "-h" => Ok(format!("{USAGE}\n")),
        "mcp" => {
            mcp::server::run_mcp();
            return ExitCode::SUCCESS;
        }
        tool @ ("chain" | "callers" | "const") => parse_chain_args(tool, &args[1..])
            .map_err(|e| format!("{e}\n{USAGE}"))
            .and_then(|a| chain_tool(tool, &a)),
        // Context: `search` is an optional command name, so searching for that word takes `cs search search`.
        first => parse_search_args(&args[usize::from(first == "search")..])
            .map_err(|e| format!("{e}\n{USAGE}"))
            .and_then(|a| search_tool(&a)),
    };
    match result {
        Ok(out) => {
            print!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("ERROR: {e}");
            ExitCode::FAILURE
        }
    }
}
