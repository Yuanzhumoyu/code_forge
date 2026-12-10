//! forge-text 词法器（logos）。行结构由 `Newline` token 保留：语句/块标签/
//! 指令都以行结束，文档的语法因此可以按行消歧。

use logos::Logos;

pub type LexError = ();

#[derive(Logos, Clone, Debug, PartialEq)]
#[logos(skip r"[ \t\r]+")]
#[logos(skip(r"#[^\n]*", allow_greedy = true))]
pub enum Token {
    #[token("forge-text")]
    ForgeText,
    #[token("target")]
    Target,
    #[token("triple")]
    Triple,
    #[token("layout")]
    Layout,
    #[token("source")]
    Source,
    #[token("module_asm")]
    ModuleAsm,
    #[token("global", priority = 3)]
    GlobalKw,
    #[token("constant", priority = 3)]
    ConstantKw,
    #[token("extern", priority = 3)]
    ExternKw,
    #[token("fn")]
    Fn,
    #[token("decl")]
    Decl,
    #[token("type")]
    TypeKw,
    #[token("ptr")]
    Ptr,
    #[token("void")]
    Void,
    #[token("cc")]
    Cc,
    #[token("...", priority = 3)]
    Ellipsis,
    #[token("attrs", priority = 3)]
    AttrsKw,

    // 指令助记符（v1 覆盖打印机现有输出；专用 token 让语句与块标签可 LALR(1) 区分）
    #[token("const")]
    Const,
    #[token("iadd")]
    Iadd,
    #[token("isub")]
    Isub,
    #[token("imul")]
    Imul,
    #[token("udiv")]
    Udiv,
    #[token("sdiv")]
    Sdiv,
    #[token("urem")]
    Urem,
    #[token("srem")]
    Srem,
    #[token("fadd")]
    Fadd,
    #[token("fsub")]
    Fsub,
    #[token("fmul")]
    Fmul,
    #[token("fdiv")]
    Fdiv,
    #[token("frem")]
    Frem,
    #[token("and")]
    And,
    #[token("or")]
    Or,
    #[token("xor")]
    Xor,
    #[token("shl")]
    Shl,
    #[token("ushr")]
    Ushr,
    #[token("sshr")]
    Sshr,
    #[token("icmp")]
    Icmp,
    #[token("fcmp")]
    Fcmp,
    #[token("select")]
    Select,
    #[token("copy")]
    Copy,
    #[token("call")]
    Call,
    #[token("vconst", priority = 3)]
    Vconst,
    #[token("load")]
    Load,
    #[token("store")]
    Store,
    #[token("alloca")]
    Alloca,
    #[token("gep")]
    Gep,
    #[token("sextend")]
    Sextend,
    #[token("uextend")]
    Uextend,
    #[token("ireduce")]
    Ireduce,
    #[token("fptrunc")]
    Fptrunc,
    #[token("fpext")]
    Fpext,
    #[token("fptosi")]
    Fptosi,
    #[token("fptoui")]
    Fptoui,
    #[token("sitofp")]
    Sitofp,
    #[token("uitofp")]
    Uitofp,
    #[token("ptrtoint")]
    Ptrtoint,
    #[token("inttoptr")]
    Inttoptr,
    #[token("bitcast")]
    Bitcast,
    #[token("ret")]
    Ret,
    #[token("jmp")]
    Jmp,
    #[token("br")]
    Br,
    #[token("unreachable")]
    Unreachable,
    #[token("switch", priority = 3)]
    Switch,
    #[token("default", priority = 3)]
    Default,
    #[token("=>", priority = 3)]
    FatArrow,

    #[token("\n")]
    Newline,
    #[token("=")]
    Eq,
    #[token(":")]
    Colon,
    #[token(",")]
    Comma,
    #[token("(")]
    LParen,
    #[token(")")]
    RParen,
    #[token("{")]
    LBrace,
    #[token("}")]
    RBrace,
    #[token("[")]
    LBracket,
    #[token("]")]
    RBracket,
    #[token("<")]
    LAngle,
    #[token(">")]
    RAngle,
    #[token("->")]
    Arrow,

    #[regex(r"i[0-9]+", |l| l.slice().to_string())]
    IntTy(String),
    #[regex(r"f[0-9]+_[0-9]+", |l| l.slice().to_string())]
    FloatFmt(String),
    #[regex(r"0x[0-9A-Fa-f]+", |l| l.slice().to_string())]
    HexLit(String),
    #[regex(r"-?[0-9]+\.[0-9]+([eE][+-]?[0-9]+)?", |l| l.slice().to_string())]
    FloatLit(String),
    #[regex(r"-?[0-9]+", |l| l.slice().to_string())]
    IntLit(String),
    #[regex(r"%[A-Za-z_.][A-Za-z0-9_.]*|%[0-9]+", |l| l.slice().to_string())]
    Local(String),
    #[regex(r"@[A-Za-z_.][A-Za-z0-9_.]*", |l| l.slice().to_string())]
    Global(String),
    #[regex(r#""([^"\\]|\\.)*""#, |l| l.slice().to_string())]
    Str(String),
    #[regex(r"[A-Za-z_][A-Za-z0-9_]*", |l| l.slice().to_string())]
    Ident(String),
}
