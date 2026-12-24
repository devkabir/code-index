# cs source index

Read this file first, then open only the files your change touches. Update it when a file, its job, or an output marker changes.

## Flow

- `main.rs` declares every module and dispatches the command. CLI arguments go through `cli.rs`, MCP calls through `mcp/server.rs`, and both end in `tools.rs`.
- Search: `tools::search_tool` → `search::query::search` → `files` (walk) → `compact` (strip comments) → `matching` → `render`.
- Chain, callers, const: `tools::chain_tool` → `CodebaseChainScanner::scan_dir` (parse every PHP file, then `link`) → `dump_chain_with`, `dump_callers`, or `dump_const`. Nothing is stored between calls.

## Files

| To change | Open | Main items |
| :--- | :--- | :--- |
| Flags, usage text | `src/cli.rs` | `USAGE`, `parse_chain_args`, `parse_search_args` |
| Default depth, tool arguments | `src/tools.rs` | `search_tool`, `chain_tool`, `DEFAULT_DEPTH` |
| MCP tool descriptions | `src/mcp/schema.rs` | `tool_list` |
| MCP protocol | `src/mcp/server.rs` | `run_mcp`, `reply` |
| Search order (definitions, then non-vendor files), definition-only queries, file limit, `no files searched` and `no definition matches` messages | `src/search/query.rs` | `search`, `MAX_FILES` |
| File walk, `.csignore`, missing folder error | `src/search/files.rs` | `source_files`, `existing_path` |
| Comment stripping | `src/search/compact.rs` | `compact_code` |
| Word match, definition match, block end | `src/search/matching.rs` | `has_word`, `is_def`, `block_end`, `matching_lines` |
| Search output, `[Class::method]` labels | `src/search/render.rs` | `render_hit`, `enclosing_method` |
| Data structures | `src/chain/types.rs` | `Target`, `Receiver`, `Call`, `HookReg`, `MethodSnippet`, `ClassInfo` |
| Scanner state, tree walk | `src/chain/scanner.rs` | `CodebaseChainScanner`, `scan_dir`, `walk` |
| Classes, traits, methods found in a file | `src/chain/declarations.rs` | `index_class`, `add_method`, `parse_trait_use` |
| Syntax node helpers | `src/chain/syntax.rs` | `text`, `field`, `call_args`, `string_literal` |
| Namespaces, `use` imports | `src/chain/scope.rs` | `Scope`, `resolve_class`, `class_ref`, `parse_imports` |
| Parameter, property, return types | `src/chain/declared_types.rs` | `declared_class`, `extract_return_type` |
| Local variable types | `src/chain/locals.rs` | `Locals`, `collect_params`, `collect_local_types` |
| Type of `$x` in `$x->m()`, `wd_di()->get()` | `src/chain/receivers.rs` | `resolve_receiver`, `resolve_di_get` |
| `add_action`, `add_filter`, `register_callback` | `src/chain/hooks.rs` | `parse_hook` |
| Calls found in a method body | `src/chain/calls.rs` | `CALL_QUERY`, `extract_calls` |
| Constants, `define()`, `const` output | `src/chain/constants.rs` | `find_const`, `dump_const` |
| Call and hook edges | `src/chain/link.rs` | `link` |
| Which method a call reaches | `src/chain/resolve.rs` | `resolve_call`, `find_in`, `UNKNOWN_RECEIVER` |
| Target name lookup, inherited methods | `src/chain/lookup.rs` | `lookup`, `lookup_inherited`, `inherited_note` |
| `chain` output | `src/chain/dump_chain.rs` | `ChainOpts`, `dump_chain_with` |
| `callers` output | `src/chain/dump_callers.rs` | `dump_callers`, `possible_callers` |

Chain tests are in `src/chain/tests.rs`. The tests for `cli`, `compact`, and `files` are at the bottom of those files.

## 0.4.0 (2026-12-21)

Added:

- `callers` prints `### Possible callers` for `->name()` calls on a receiver of unknown type.
- `chain` and `callers` accept a class that inherits the method and print `[X is declared in Y]`.
- `cs search ...`, `--refs`, `--help`, and `-h` work. Unknown flags and extra arguments exit 1.

Trimmed before release. Do not add these back unless the user asks:

- `not_found()`, which listed methods with the same name when a lookup failed. A failed lookup prints only `ERROR: Method 'X' not found.`
- `MAX_LISTED`, a 20-item limit on possible callers. The list has no limit now.
- `UntypedCall`, `untyped_calls`, and `Call::method`. `possible_callers` finds these calls from the text of each stored call.

Split: the old `src/chain.rs` became `src/chain/`, and `src/main.rs` keeps only the module tree and command dispatch.

## Known gaps

- `NO MATCHES` does not say when `.csignore` excludes only part of the searched folder. The `no files searched` error covers only a folder with nothing left to search.
- `callers` on a child method misses calls typed as the parent. They link to the parent's method.
- Ordinary calls outside a function or method are not recorded. Hooks and `define()` there are.
- An untyped `->register_callback()` call is recorded only as a `@cron` hook, so it is not a possible caller.
- Dynamic method names such as `$this->$method()`, array keys, and property reads are not tracked.
