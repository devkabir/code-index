use serde_json::{Value, json};

pub(super) fn tool_list() -> Value {
    json!([
        {
            "name": "search_code",
            "description": "Whole-identifier search (all terms required) over a comment-stripped, unindented copy of the code. Output: `# file`, then `[def]` full definition blocks (max 80 lines), then `L#:code` hit lines (max 8/file). A query with a definition keyword (`function X`, `class X`) returns only files that define X. Files under vendor/ rank after the rest. Markers: `[+N more lines]`, `[showing N of M files]`, `NO MATCHES`, `NO MATCHES: no definition matches`.`ERROR: no files searched` means the folder is excluded by .csignore or has no file with that ext, not that the code is absent. Lines lack comments and indentation: Read the file before quoting, editing, or claiming something is absent.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "folder": { "type": "string", "description": "Folder to search, relative to the project root. Plugin code: <plugin>/src. Libraries: <plugin>/vendor. \"\" = whole repo" },
                    "ext": { "type": "string", "description": "File extensions, | separated, e.g. php or js|jsx. \"\" = all" },
                    "refs": { "type": "boolean", "description": "true = show definitions as one line (use when listing references)" }
                },
                "required": ["query", "folder"]
            }
        },
        {
            "name": "chain",
            "description": "PHP call chain from a method (Class::method, Ns\\Class::method, bare method) or hook (hook:<name>): each step's full body, resolved constants, hook edges (hook@priority, @cron for register_callback), then unresolved calls. An inherited or trait method resolves to its declaring class. Marker: `[X is declared in Y]`. Parses folder on every call, so keep it narrow.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string" },
                    "folder": { "type": "string", "description": "Folder to parse, relative to the project root, e.g. wp-content/plugins/wp-defender/src" },
                    "list": { "type": "boolean", "description": "true = step names only, no code" },
                    "show": { "type": "string", "description": "Print only this method from the chain" },
                    "depth": { "type": "integer", "description": "Max call depth from target (0 = target only). Default 1; unlimited with list or show. Marker: `[+N callees below depth D]`" }
                },
                "required": ["target", "folder"]
            }
        },
        {
            "name": "callers",
            "description": "PHP caller tree of a method, including hook registrations (hook@priority → method via registering method). An inherited or trait method resolves to its declaring class, and the tree covers every user of that method. Marker: `[X is declared in Y]`. `### Possible callers` lists calls to the same method name on a receiver of unknown type: check each one before treating it as a caller. Array keys and properties are not tracked: use search_code.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string" },
                    "folder": { "type": "string", "description": "Folder to parse, relative to the project root" }
                },
                "required": ["target", "folder"]
            }
        },
        {
            "name": "const",
            "description": "Resolve a PHP class constant (Class::NAME or NAME), define() or namespaced const to its value and location.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string" },
                    "folder": { "type": "string", "description": "Folder to parse, relative to the project root" }
                },
                "required": ["target", "folder"]
            }
        }
    ])
}
