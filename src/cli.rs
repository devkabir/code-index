use serde_json::{Value, json};

pub const USAGE: &str = "Usage: cs <[search] [--refs] \"query\" [folder] [ext] | chain [--list] [--show <Method>] [--depth <N>] <method_or_hook> [path] | callers <method> [path] | const <NAME> [path] | mcp | --help>";

// Context: a bad flag must fail loudly; silently ignoring `--depth x` would print the full unbounded chain.
pub fn parse_chain_args(tool: &str, args: &[String]) -> Result<Value, String> {
    let is_chain = tool == "chain";
    let (mut list, mut show, mut depth) = (false, None, None);
    let mut pos: Vec<&str> = Vec::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--list" if is_chain => list = true,
            "--show" if is_chain => show = Some(it.next().ok_or("--show needs a method name")?),
            "--depth" if is_chain => {
                let v = it.next().ok_or("--depth needs a number")?;
                depth = Some(v.parse::<u64>().map_err(|_| format!("--depth needs a number, got '{v}'"))?);
            }
            flag if flag.starts_with("--") => return Err(format!("unknown flag '{flag}'")),
            s => pos.push(s),
        }
    }
    let (target, folder) = match pos.as_slice() {
        [] => return Err("missing target".into()),
        [target] => (*target, "."),
        [target, folder] => (*target, *folder),
        [_, _, extra @ ..] => return Err(format!("too many arguments: {}", extra.join(" "))),
    };
    Ok(json!({ "target": target, "folder": folder, "list": list, "show": show, "depth": depth }))
}

// Context: a stray flag or argument must fail loudly; read as a folder or extension it would return a false "NO MATCHES".
pub fn parse_search_args(args: &[String]) -> Result<Value, String> {
    let (flags, pos): (Vec<&str>, Vec<&str>) = args.iter().map(String::as_str).partition(|a| a.starts_with("--"));
    if let Some(flag) = flags.iter().find(|f| **f != "--refs") {
        return Err(format!("unknown flag '{flag}'"));
    }
    let (query, folder, ext) = match pos.as_slice() {
        [] | ["", ..] => return Err("missing query".into()),
        [query] => (*query, "", ""),
        [query, folder] => (*query, *folder, ""),
        [query, folder, ext] => (*query, *folder, *ext),
        [_, _, _, extra @ ..] => return Err(format!("too many arguments: {}", extra.join(" "))),
    };
    Ok(json!({ "query": query, "folder": folder, "ext": ext, "refs": !flags.is_empty() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_chain_args_reads_flags_and_rejects_bad_input() {
        let args = |s: &str| s.split_whitespace().map(String::from).collect::<Vec<_>>();

        let parsed = parse_chain_args("chain", &args("--list --depth 2 --show Run A::run src")).unwrap();
        assert_eq!(parsed, json!({ "target": "A::run", "folder": "src", "list": true, "show": "Run", "depth": 2 }));
        assert_eq!(parse_chain_args("callers", &args("A::run")).unwrap()["folder"], ".");
        assert!(parse_chain_args("callers", &args("--list A::run")).unwrap_err().contains("unknown flag '--list'"));

        for (bad, msg) in [
            ("--depth x A::run", "got 'x'"),
            ("A::run --depth", "--depth needs a number"),
            ("A::run --show", "--show needs a method name"),
            ("--lsit A::run", "unknown flag '--lsit'"),
            ("--list", "missing"),
            ("A::run src extra", "too many arguments: extra"),
        ] {
            let err = parse_chain_args("chain", &args(bad)).unwrap_err();
            assert!(err.contains(msg), "{bad}: {err}");
        }
    }
}
