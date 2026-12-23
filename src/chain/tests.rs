use super::{ChainOpts, CodebaseChainScanner};
use std::fs;

fn scan(name: &str, files: &[(&str, &str)]) -> CodebaseChainScanner {
    let dir = std::env::temp_dir().join(format!("cs-chain-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    for (file, php) in files {
        fs::write(dir.join(file), php).unwrap();
    }
    let mut scanner = CodebaseChainScanner::default();
    scanner.scan_dir(&dir);
    let _ = fs::remove_dir_all(&dir);
    scanner
}

fn steps(out: &str) -> Vec<&str> {
    out.lines()
        .filter_map(|l| l.strip_prefix("### ["))
        .filter_map(|l| l.split_once("] "))
        .filter_map(|(_, rest)| rest.split(" (").next())
        .collect()
}

fn notes(out: &str) -> Vec<&str> {
    out.lines().filter(|l| l.starts_with("- ")).collect()
}

#[test]
fn parses_declarations_and_scopes_calls() {
    let scanner = scan(
        "basic",
        &[(
            "sample.php",
            r#"<?php
function boot() { helper(); }
function helper() {}
class A {
    function run() { $this->save(); self::stop(); other(); Plain::go(); }
    function save() {}
    function stop() {}
}
class B { function save() {} }
trait T { function t() { $this->save(); } }
interface I { function decl(); }
enum E { case X; function e() { boot(); } }
"#,
        )],
    );

    for key in ["boot", "helper", "A::run", "A::save", "A::stop", "B::save", "T::t", "I::decl", "E::e"] {
        assert!(!scanner.dump_chain(key).contains("ERROR"), "not indexed: {key}");
    }

    let run = scanner.dump_chain("A::run");
    assert_eq!(steps(&run), ["A::run", "A::save", "A::stop"], "{run}");
    assert!(run.contains("External functions: other\n") && run.contains("`Plain::go()`: unresolved"), "{run}");

    assert_eq!(steps(&scanner.dump_chain("boot")), ["boot", "helper"]);
    assert_eq!(steps(&scanner.dump_chain("T::t")), ["T::t"], "trait $this call leaked");
    assert_eq!(steps(&scanner.dump_chain("E::e")), ["E::e", "boot", "helper"]);
    assert_eq!(steps(&scanner.dump_chain("run")), ["A::run", "A::save", "A::stop"]);
    assert!(scanner.dump_chain("save").contains("ambiguous"));
    assert!(scanner.dump_chain("nope").contains("not found"));
}

#[test]
fn resolves_namespaces_and_imports() {
    let scanner = scan(
        "ns",
        &[
            (
                "a.php",
                r#"<?php
namespace App\Models;
class User { function save() { helper(); \strlen('x'); } }
function helper() {}
"#,
            ),
            (
                "b.php",
                r#"<?php
namespace App\Http;
use App\Models\User;
use App\{Models\User as U2};
use function App\Models\helper as h;
class Controller {
    function run() { User::save(); U2::SAVE(); h(); \App\Models\helper(); Models\Nope::x(); }
}
"#,
            ),
            (
                "c.php",
                r#"<?php
namespace One { class A { function a() {} } }
namespace Two { use One\A; class B { function b() { A::a(); } } }
namespace Three { class C { function c() { A::a(); } } }
"#,
            ),
        ],
    );

    let run = scanner.dump_chain("App\\Http\\Controller::run");
    assert_eq!(steps(&run), ["App\\Http\\Controller::run", "App\\Models\\User::save", "App\\Models\\helper"], "{run}");
    let n = notes(&run);
    assert_eq!(n.len(), 1, "{run}");
    assert!(n.iter().any(|l| l.contains("b.php:L7 `Models\\Nope::x()`: unresolved")), "{run}");

    assert_eq!(steps(&scanner.dump_chain("\\app\\models\\user::save")), ["App\\Models\\User::save", "App\\Models\\helper"]);
    assert_eq!(steps(&scanner.dump_chain("User::save"))[0], "App\\Models\\User::save");
    assert_eq!(steps(&scanner.dump_chain("Two\\B::b")), ["Two\\B::b", "One\\A::a"]);
    let c = scanner.dump_chain("Three\\C::c");
    assert_eq!(steps(&c), ["Three\\C::c"], "import leaked across namespace blocks: {c}");
    assert!(c.contains("`A::a()`: unresolved"), "{c}");
}

#[test]
fn reports_duplicates_as_ambiguous() {
    let scanner = scan(
        "dup",
        &[
            ("one.php", "<?php\nnamespace App\\One;\nclass Svc { function go() {} }\nclass Dup { function go() {} }\n"),
            ("two.php", "<?php\nnamespace App\\Two;\nclass Svc { function go() {} }\n"),
            ("three.php", "<?php\nnamespace App\\One;\nclass Dup { function go() {} }\nclass Caller { function run() { Dup::go(); } }\n"),
        ],
    );

    let short = scanner.dump_chain("Svc::go");
    assert!(short.contains("ambiguous"), "{short}");
    assert!(short.contains("App\\One\\Svc::go (") && short.contains("one.php:L3"), "{short}");
    assert!(short.contains("App\\Two\\Svc::go (") && short.contains("two.php:L3"), "{short}");
    assert_eq!(steps(&scanner.dump_chain("App\\One\\Svc::go")), ["App\\One\\Svc::go"]);

    let dup = scanner.dump_chain("App\\One\\Dup::go");
    assert!(dup.contains("ambiguous") && dup.contains("one.php:L4") && dup.contains("three.php:L3"), "{dup}");

    let caller = scanner.dump_chain("Caller::run");
    assert_eq!(steps(&caller), ["App\\One\\Caller::run"]);
    assert!(caller.contains("`Dup::go()`: ambiguous") && caller.contains("one.php:L4") && caller.contains("three.php:L3"), "{caller}");
}

#[test]
fn resolves_traits_and_parents() {
    let scanner = scan(
        "traits",
        &[(
            "t.php",
            r#"<?php
trait Hello { function say() {} function hi() {} }
trait World { function say() {} function hi() {} }
class Base { function up() {} function say() {} }
class Child extends Base {
    use Hello, World { Hello::say insteadof World; World::say as worldSay; }
    function run() { $this->say(); $this->worldSay(); self::up(); static::UP(); parent::say(); $this?->say(); }
    function bad() { $this->hi(); $obj->x(); $this->$dyn(); parent::nope(); }
}
class Own extends Base { use Hello; function say() {} function go() { $this->say(); $this->up(); } }
class Mid extends Base { use Hello; function go() { $this->say(); } }
"#,
        )],
    );

    assert_eq!(
        steps(&scanner.dump_chain("Child::run")),
        ["Child::run", "Hello::say", "World::say", "Base::up", "Base::say"]
    );

    let bad = scanner.dump_chain("Child::bad");
    assert_eq!(steps(&bad), ["Child::bad"]);
    let n = notes(&bad);
    assert_eq!(n.len(), 3, "dynamic $this->$dyn() must not be reported: {bad}");
    assert!(n[0].contains("`$this->hi()`: trait conflict") && n[0].contains("Hello::hi (") && n[0].contains("World::hi ("), "{bad}");
    assert!(n[1].contains("`$obj->x()`: unresolved: receiver type unknown"), "{bad}");
    assert!(n[2].contains("`parent::nope()`: unresolved"), "{bad}");

    assert_eq!(steps(&scanner.dump_chain("Own::go")), ["Own::go", "Own::say", "Base::up"]);
    assert_eq!(steps(&scanner.dump_chain("Mid::go")), ["Mid::go", "Hello::say"], "trait must win over parent");
}

#[test]
fn hook_registrations_resolve_callbacks_and_sort_by_priority() {
    let scanner = scan(
        "hooks",
        &[(
            "hooks.php",
            r#"<?php
function func() {}
class Q { function m5() {} function run() {} }
class A {
    function f() {
        add_action('init', [$this, 'm'], 20);
        add_action('init', array(self::class, "m2"), 5);
        add_action('init', 'func');
        add_action('init', [wd_di()->get(Q::class), 'm5'], PRIO);
        add_action('init', [$this, 'missing']);
        wd_di()->get(Q::class)->run();
    }
    function m() {}
    function m2() {}
}
add_filter('top', 'A::m');
"#,
        )],
    );

    let out = scanner.dump_chain("hook:init");
    let regs: Vec<&str> = out.lines().skip(1).take_while(|l| l.starts_with("- ")).collect();
    assert_eq!(regs, ["- init@5 → A::m2", "- init@10 → func", "- init@20 → A::m", "- init@PRIO (unknown priority) → Q::m5"], "{out}");
    assert_eq!(out.matches("`add_action('init', [$this, 'missing'])`").count(), 1, "unresolved hook note must appear once: {out}");

    assert_eq!(steps(&scanner.dump_chain("top")), ["A::m"], "bare hook name falls back to hook lookup");

    let f = steps(&scanner.dump_chain("A::f")).join(",");
    assert!(f.starts_with("A::f,") && f.contains("Q::run") && f.contains("A::m2"), "{f}");
    assert!(scanner.dump_chain("hook:nope").starts_with("ERROR: Hook 'nope' not found."));
}

#[test]
fn callers_print_each_caller_under_its_callee() {
    let scanner = scan(
        "callers",
        &[(
            "c.php",
            r#"<?php
class Svc { function leaf() {} }
class P1 { function a() { (new Svc)->leaf(); } }
class P2 { function b() { (new Svc)->leaf(); (new P1)->a(); } }
class G1 { function g1() { (new P1)->a(); } }
class G2 { function g2() { (new P2)->b(); } }
class H {
    function boot() { add_action('init', [$this, 'cb'], 5); }
    function cb() {}
}
"#,
        )],
    );

    let out = scanner.dump_callers("Svc::leaf");
    let lines: Vec<&str> = out.lines().skip(1).map(|l| l.split(" (").next().unwrap_or(l)).collect();
    assert_eq!(
        lines,
        ["- P1::a", "  - P2::b", "    - G2::g2", "  - G1::g1", "- P2::b"],
        "{out}"
    );
    assert!(out.contains("- P2::b (see above)"), "{out}");

    let cb = scanner.dump_callers("H::cb");
    assert!(cb.contains("- init@5 → H::cb (via H::boot ("), "{cb}");
    assert!(!cb.lines().any(|l| l.starts_with("- H::boot")), "registering a hook is not a call: {cb}");
    assert!(scanner.dump_callers("G1::g1").contains("(no callers found)"));
}

#[test]
fn resolves_locals_typed_and_injected_properties() {
    let scanner = scan(
        "locals",
        &[(
            "l.php",
            r#"<?php
class X { function m() {} }
class Y { function m() {} }
class Q { function add() {} }
class N { function n() {} }
class D { function d() {} }
class Flow {
    function run(X $p) {
        $o = new X(); $o->m();
        $o = new Y(); $o->m();
        $o = make(); $o->m();
        $a = $b = new Q(); $a->add();
        $p->m();
    }
}
class Base {
    private ?Q $queue;
    function __construct(private X $x, D $d) { $this->d = $d; $this->n = new N(); }
}
class Child extends Base {
    function go() { $this->queue->add(); $this->x->m(); $this->d->d(); $this->n->n(); }
}
"#,
        )],
    );

    let run = scanner.dump_chain("Flow::run");
    assert_eq!(steps(&run), ["Flow::run", "X::m", "Y::m", "Q::add"], "{run}");
    assert!(run.contains("`$o->m()`: unresolved: receiver type unknown"), "reassignment to an unknown value must drop the old type: {run}");

    let go = scanner.dump_chain("Child::go");
    assert_eq!(steps(&go), ["Child::go", "Q::add", "X::m", "D::d", "N::n"], "{go}");
}

#[test]
fn chain_list_show_and_depth_limit_output() {
    let scanner = scan(
        "opts",
        &[(
            "o.php",
            "<?php\nclass A { function a() { $this->b(); } function b() { $this->c(); } function c() { other(); } }\n",
        )],
    );
    let opts = |list, show: Option<&str>, depth| ChainOpts { list, show: show.map(String::from), depth };

    let list = scanner.dump_chain_with("A::a", &opts(true, None, None));
    assert_eq!(steps(&list), ["A::a", "A::b", "A::c"]);
    assert!(!list.contains("```") && !list.contains("Unresolved"), "{list}");

    let show = scanner.dump_chain_with("A::a", &opts(false, Some("c"), None));
    assert_eq!(steps(&show), ["A::c"], "{show}");
    assert!(show.contains("function c()") && !show.contains("function b()"), "{show}");
    assert!(scanner.dump_chain_with("A::a", &opts(false, Some("zzz"), None)).contains("not in chain"));

    assert_eq!(steps(&scanner.dump_chain_with("A::a", &opts(false, None, Some(0)))), ["A::a"]);
    assert_eq!(steps(&scanner.dump_chain_with("A::a", &opts(false, None, Some(1)))), ["A::a", "A::b"]);
}

#[test]
fn lists_functions_defined_outside_the_folder_on_one_line() {
    let scanner = scan(
        "builtins",
        &[(
            "b.php",
            r#"<?php
namespace App;
class A { function a() { strlen('x'); \wp_die(); is_array([]); is_mine(); \App\Helpers\wp_x(); file_helper(); } }
"#,
        )],
    );
    let out = scanner.dump_chain("App\\A::a");
    assert!(notes(&out).is_empty(), "{out}");
    assert!(out.contains("External functions: strlen, wp_die, is_array, is_mine, App\\Helpers\\wp_x, file_helper\n"), "{out}");
}

#[test]
fn inlines_inherited_constants_and_indexes_defines() {
    let scanner = scan(
        "consts",
        &[(
            "k.php",
            r#"<?php
namespace App;
interface Limits { const MAX = 9; }
class Base implements Limits { const Z = 'z'; }
class C extends Base {
    const TTL = 12 * HOUR_IN_SECONDS;
    function go() { return self::TTL + parent::Z + static::MAX + Base::MAX + Nope::X; }
}
class Boot { function define_constants() { define('WD_FOO', 42); } }
define('WD_TOP', 'top');
const NS_C = 1;
"#,
        )],
    );

    let go = scanner.dump_chain("App\\C::go");
    assert!(
        go.contains("Consts: self::TTL = 12 * HOUR_IN_SECONDS, parent::Z = 'z', static::MAX = 9, Base::MAX = 9\n"),
        "{go}"
    );

    assert!(scanner.dump_const("WD_FOO").starts_with("WD_FOO = 42 ("), "define() inside a method");
    assert!(scanner.dump_const("WD_TOP").starts_with("WD_TOP = 'top' ("));
    assert!(scanner.dump_const("NS_C").starts_with("App\\NS_C = 1 ("));
    assert!(scanner.dump_const("TTL").starts_with("App\\C::TTL = 12 * HOUR_IN_SECONDS ("));
    assert!(scanner.dump_const("NOPE").starts_with("ERROR"));
}

#[test]
fn resolves_hook_names_from_constants() {
    let scanner = scan(
        "hook_consts",
        &[(
            "h.php",
            r#"<?php
namespace App;
define('GLOBAL_HOOK', 'wpdef_global_evt');
class Hooks { const EXT = 'wpdef_ext_evt'; }
class Worker {
    const HOOK = 'wpdef_crawler_dns_worker';
    function boot() {
        add_action(self::HOOK, [$this, 'run'], 5);
        add_filter(Hooks::EXT, [$this, 'ext']);
        add_action(GLOBAL_HOOK, [$this, 'glob']);
    }
    function run() {}
    function ext() {}
    function glob() {}
}
"#,
        )],
    );

    let boot = scanner.dump_chain("App\\Worker::boot");
    assert!(boot.contains("- wpdef_crawler_dns_worker@5 → App\\Worker::run\n"), "{boot}");
    assert!(boot.contains("- wpdef_ext_evt@10 → App\\Worker::ext\n"), "{boot}");
    assert!(boot.contains("- wpdef_global_evt@10 → App\\Worker::glob\n"), "{boot}");

    let by_hook = scanner.dump_chain("hook:wpdef_crawler_dns_worker");
    assert_eq!(steps(&by_hook), ["App\\Worker::run"], "{by_hook}");
    assert!(by_hook.contains("- wpdef_crawler_dns_worker@5 → App\\Worker::run\n"), "{by_hook}");

    let callers = scanner.dump_callers("App\\Worker::run");
    assert!(callers.contains("wpdef_crawler_dns_worker@5 → App\\Worker::run"), "{callers}");
}

#[test]
fn parses_register_callback_as_cron_hook() {
    let scanner = scan(
        "cron_hooks",
        &[(
            "c.php",
            r#"<?php
namespace App;
class Dns_Queue {
    const CRON_HOOK = 'wpdef_crawler_dns_worker';
    function register($cron) {
        $cron->register_callback(self::CRON_HOOK, [$this, 'process'], 'every_5_min');
    }
    function process() { $this->work(); }
    function work() {}
}
"#,
        )],
    );

    let reg = scanner.dump_chain("App\\Dns_Queue::register");
    assert_eq!(steps(&reg), ["App\\Dns_Queue::register", "App\\Dns_Queue::process", "App\\Dns_Queue::work"], "{reg}");
    assert!(reg.contains("- wpdef_crawler_dns_worker@cron → App\\Dns_Queue::process\n"), "{reg}");
    assert!(!reg.contains("Unresolved calls"), "{reg}");

    let by_hook = scanner.dump_chain("hook:wpdef_crawler_dns_worker");
    assert_eq!(steps(&by_hook), ["App\\Dns_Queue::process", "App\\Dns_Queue::work"], "{by_hook}");
    assert!(by_hook.contains("- wpdef_crawler_dns_worker@cron → App\\Dns_Queue::process\n"), "{by_hook}");

    let callers = scanner.dump_callers("App\\Dns_Queue::process");
    assert!(callers.contains("wpdef_crawler_dns_worker@cron → App\\Dns_Queue::process"), "{callers}");
}

#[test]
fn follows_declared_return_types() {
    let scanner = scan(
        "ret_types",
        &[(
            "r.php",
            r#"<?php
namespace App;
class Known_Bots {
    function is_known_bot(): bool { return true; }
    function chain(): self { return $this; }
}
class Known_Bots_Factory {
    static function create(): Known_Bots { return new Known_Bots(); }
}
class Base {
    static function make(): static { return new static(); }
}
class Sub extends Base {
    function sub_only() {}
}
function get_bots(): ?Known_Bots { return new Known_Bots(); }
class Runner {
    function helper(): ?Known_Bots { return new Known_Bots(); }
    function go() {
        Known_Bots_Factory::create()->is_known_bot();
        $this->helper()->chain()->is_known_bot();
        get_bots()->is_known_bot();
        Sub::make()->sub_only();
        $b = Known_Bots_Factory::create();
        $b->is_known_bot();
    }
}
"#,
        )],
    );

    let go = scanner.dump_chain("App\\Runner::go");
    assert_eq!(
        steps(&go),
        [
            "App\\Runner::go",
            "App\\Known_Bots_Factory::create",
            "App\\Known_Bots::is_known_bot",
            "App\\Runner::helper",
            "App\\Known_Bots::chain",
            "App\\get_bots",
            "App\\Base::make",
            "App\\Sub::sub_only",
        ],
        "{go}"
    );
    assert!(!go.contains("Unresolved calls"), "{go}");
}

#[test]
fn register_callback_keeps_call_edge_for_typed_receiver() {
    let scanner = scan(
        "cron_edge",
        &[(
            "e.php",
            r#"<?php
namespace App;
class Cron {
    function register_callback(string $hook, callable $cb, int $every) {}
}
class Job {
    const HOOK = 'wpdef_job_evt';
    function boot(Cron $cron) {
        $cron->register_callback(self::HOOK, [$this, 'tick'], 3600);
    }
    function tick() {}
}
"#,
        )],
    );

    let boot = scanner.dump_chain("App\\Job::boot");
    assert_eq!(steps(&boot), ["App\\Job::boot", "App\\Cron::register_callback", "App\\Job::tick"], "{boot}");
    assert!(boot.contains("- wpdef_job_evt@cron → App\\Job::tick\n"), "{boot}");
    assert!(!boot.contains("Unresolved calls"), "{boot}");

    let callers = scanner.dump_callers("App\\Cron::register_callback");
    assert!(callers.contains("App\\Job::boot"), "{callers}");
}

#[test]
fn static_return_type_binds_to_receiver_class() {
    let scanner = scan(
        "static_ret",
        &[(
            "s.php",
            r#"<?php
namespace App;
class Base {
    function make(): static { return $this; }
}
class Sub extends Base {
    function sub_only() {}
    function make(): static { return parent::make(); }
    function go() {
        $this->make()->sub_only();
        parent::make()->sub_only();
    }
}
class Holder {
    private Sub $sub;
    function run() {
        $this->sub->make()->sub_only();
        $s = new Sub();
        $s->make()->make()->sub_only();
    }
}
"#,
        )],
    );

    let go = scanner.dump_chain("App\\Sub::go");
    assert!(steps(&go).contains(&"App\\Sub::sub_only"), "{go}");
    assert!(!go.contains("Unresolved calls"), "{go}");

    let run = scanner.dump_chain("App\\Holder::run");
    assert!(steps(&run).contains(&"App\\Sub::sub_only"), "{run}");
    assert!(!run.contains("Unresolved calls"), "{run}");
}
