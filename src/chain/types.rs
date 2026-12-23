use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub(super) enum Target {
    Own(String),
    Parent(String),
    Class(String, String),
    Prop(String, String),
    CallResult(Box<Target>, String),
    Func(Vec<String>),
    Dynamic,
}

#[derive(Clone, Debug)]
pub(super) enum ReturnType {
    SelfType,
    StaticType,
    Parent,
    Class(String),
}

#[derive(Clone, Debug)]
pub(super) enum HookConst {
    Class(ConstRef),
    Global(Vec<String>),
}

#[derive(Clone, Debug)]
pub(super) struct ConstInfo {
    pub(super) key: String,
    pub(super) value: String,
    pub(super) file_path: PathBuf,
    pub(super) line: usize,
}

#[derive(Clone, Debug)]
pub(super) struct Call {
    pub(super) text: String,
    pub(super) line: usize,
    pub(super) target: Target,
}

#[derive(Clone, Debug)]
pub(super) struct HookReg {
    pub(super) hook: String,
    pub(super) hook_const: Option<HookConst>,
    pub(super) priority: String,
    pub(super) priority_num: i64,
    pub(super) target: Target,
    pub(super) line: usize,
    pub(super) raw: String,
    pub(super) from_method: Option<usize>,
    pub(super) file_path: PathBuf,
    pub(super) resolved: Option<usize>,
    pub(super) note: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct HookEdge {
    pub(super) hook: String,
    pub(super) priority: String,
    pub(super) target: usize,
}

// Context: `Own` covers $this, self:: and static::, which read the enclosing class.
#[derive(Clone, Debug)]
pub(super) enum Receiver {
    Own,
    Parent,
    Class(String),
    Prop(String),
    Call(Box<Target>),
}

impl Receiver {
    pub(super) fn into_target(self, method: String) -> Target {
        match self {
            Receiver::Own => Target::Own(method),
            Receiver::Parent => Target::Parent(method),
            Receiver::Class(c) => Target::Class(c, method),
            Receiver::Prop(p) => Target::Prop(p, method),
            Receiver::Call(c) => Target::CallResult(c, method),
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct ConstRef {
    pub(super) display: String,
    pub(super) owner: Receiver,
    pub(super) name: String,
}

#[derive(Clone, Debug)]
pub(super) struct MethodSnippet {
    pub(super) key: String,
    pub(super) file_path: PathBuf,
    pub(super) start_line: usize,
    pub(super) end_line: usize,
    pub(super) code: String,
    pub(super) class: Option<usize>,
    pub(super) return_type: Option<ReturnType>,
    pub(super) calls: Vec<Call>,
    pub(super) edges: Vec<usize>,
    pub(super) hook_edges: Vec<HookEdge>,
    pub(super) const_refs: Vec<ConstRef>,
    pub(super) notes: Vec<String>,
    pub(super) external: Vec<String>,
}

#[derive(Default)]
pub(super) struct ClassInfo {
    pub(super) fqn: String,
    pub(super) parent: Option<String>,
    pub(super) interfaces: Vec<String>,
    pub(super) traits: Vec<String>,
    // Context: (trait fqn lowercase, method lowercase) removed by `insteadof`.
    pub(super) excluded: Vec<(String, String)>,
    // Context: (source trait, original method lowercase, alias lowercase) from `as`.
    pub(super) aliases: Vec<(Option<String>, String, String)>,
    pub(super) methods: HashMap<String, usize>,
    pub(super) props: HashMap<String, String>,
}
