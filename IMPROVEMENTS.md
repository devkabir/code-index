# cs improvements

Gaps found while tracing the WP Defender fake-bot request flow (DEF-5034). Each gap forced a fallback to grep, sed, awk, or Read.

## Must-have

| # | Add | Gap it fixes |
|---|---|---|
| 1 | Enclosing method on every flat-search hit: `L105 [Notfound_Lockout::maybe_detect_suspicious_request]` | Read file to find method holding a line |
| 2 | Hooks as edges: parse `add_action` / `add_filter` callbacks, show `init@1 → Class::method` in `chain` | No hook → callback view |
| 3 | `cs callers 'Class::method'`: reverse chain, includes hook registrations | Manual caller hunts |
| 4 | Resolve `wd_di()->get( X::class )` to `X`; follow `->m()` on it | All DI calls "receiver type unknown" |
| 5 | Resolve `$x = new X()`, typed properties, constructor-injected properties | `$bot->is_ip()`, `$this->dns_queue->add()` unresolved |
| 6 | Fix: `folder` = single file returns `NO MATCHES` for `add_action` (exists at `class-notfound-lockout.php:50`) | False "no match"; search the file or return `ERROR` |

## Output control

| # | Add | Gap it fixes |
|---|---|---|
| 7 | `chain --list`: headers only | grep on `### [` |
| 8 | `chain --show 'Method'`: one method body | awk block extraction |
| 9 | `chain --depth N` | 36KB output spilled to file |
| 10 | Hide PHP built-ins and WordPress core functions from "Unresolved calls" | Noise hides real gaps |
| 11 | Inline class constant values (`self::CACHE_TTL = 12 * HOUR_IN_SECONDS`) or `cs const NAME` | grep for TTLs and limits |

## Skill rule (cs-code-search SKILL.md)

- Line → enclosing method: use 1; never Read.
- What runs on a hook: use 2 or 3.
- Never pipe cs output into grep, sed, or awk; use 7 and 8.

## Priority

1, 2, 4 first.
