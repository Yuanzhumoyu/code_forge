//! forge-text 语法树（v1）。名字保留前缀（`%x`/`@f`），由语义层剥离。

#[derive(Clone, Debug)]
pub enum Item {
    Triple(String),
    Layout(String),
    Source(String),
    ModuleAsm(String),
    TypeDef {
        name: String,
        ty: TypeAst,
    },
    Global {
        prefix: Vec<ItemPrefix>,
        name: String,
        ty: TypeAst,
        constant: bool,
        init: Option<InitVal>,
        align: u32,
    },
    Function(FnAst),
    Decl(FnAst),
}

#[derive(Clone, Debug)]
pub struct FnAst {
    pub name: String,
    pub prefix: Vec<ItemPrefix>,
    pub params: Vec<Param>,
    pub variadic: bool,
    pub ret: TypeAst,
    pub ret_attrs: Vec<ParamAttr>,
    pub cc: Option<String>,
    pub fn_attrs: Vec<String>,
    pub blocks: Vec<BlockAst>,
}

#[derive(Clone, Debug)]
pub struct Param {
    pub ty: TypeAst,
    pub name: String,
    pub attrs: Vec<ParamAttr>,
}

#[derive(Clone, Debug)]
pub enum ItemPrefix {
    Simple(String),
    WithIdent(String, String),
    WithInt(String, String),
}

#[derive(Clone, Debug)]
pub enum ParamEntry {
    Param(Param),
    Variadic,
}

#[derive(Clone, Debug)]
pub enum ParamAttr {
    Simple(String),
    WithType(String, TypeAst),
    WithInt(String, String),
}

#[derive(Clone, Debug)]
pub enum TypeAst {
    Void,
    Int(String),
    Fmt(String),
    Ptr,
    /// 标识符类型名（`half`/`float`/`double`/`fp128`/`bfloat` 或用户命名）。
    Name(String),
    /// `%name` 命名的结构体/别名。
    Named(String),
    Array(String, Box<TypeAst>),
    Vector(String, Box<TypeAst>),
    Struct(Vec<TypeAst>),
}

#[derive(Clone, Debug)]
pub struct BlockAst {
    pub label: String,
    pub params: Vec<Param>,
    pub stmts: Vec<StmtAst>,
}

#[derive(Clone, Debug)]
pub struct StmtAst {
    pub results: Vec<String>,
    pub op: String,
    pub args: Vec<Arg>,
    pub mem: Option<(String, Vec<String>)>,
}

#[derive(Clone, Debug)]
pub enum Arg {
    Local(String),
    BlockCall(String, Vec<Arg>),
    Global(String),
    Int(String),
    Hex(String),
    Float(String),
    IntTy(String),
    Fmt(String),
    Ptr,
    Void,
    Ident(String),
    Const(TypeAst, ConstVal),
    AllocaMeta {
        ty: TypeAst,
        meta: Vec<(String, String)>,
    },
    Vconst {
        ty: TypeAst,
        lanes: Vec<String>,
        big: bool,
    },
    /// switch 载荷：case 值 → 目标块（可带实参），default 目标。
    Switch {
        cases: Vec<(String, Arg)>,
        default: Option<Box<Arg>>,
    },
}

#[derive(Clone, Debug)]
pub enum ConstVal {
    Int(String),
    Hex(String),
    Float(String),
}

/// 把声明位置的类型转成参数位置的 token 形态（转换指令的 `to <ty>` 复用）。
pub fn type_to_arg(t: TypeAst) -> Arg {
    match t {
        TypeAst::Void => Arg::Void,
        TypeAst::Int(s) => Arg::IntTy(s),
        TypeAst::Fmt(s) => Arg::Fmt(s),
        TypeAst::Ptr => Arg::Ptr,
        TypeAst::Name(s) => Arg::Ident(s),
        TypeAst::Named(s) => Arg::Local(s),
        other => Arg::Ident(format!("{other:?}")),
    }
}

#[derive(Clone, Debug)]
pub enum InitVal {
    Int(String),
    Hex(String),
    Float(String),
    CString(String),
}

#[derive(Clone, Debug)]
pub enum SwitchEntry {
    Case(String, Arg),
    Default(Arg),
}
