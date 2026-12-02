//! 独立 LLVM 调用者检查变体布局与 tag 更新；跨编译器只传 C 标量/指针。
//! 此测试只验 Windows x64 执行；窄位宽与大小端语义另由 lower::enum_value 测试覆盖。
#![cfg(all(windows, target_arch = "x86_64"))]
use std::path::Path;
use std::process::Command;

fn checked(command: &mut Command) {
    let out = command.output().unwrap();
    assert!(
        out.status.success(),
        "{command:?}: {}\n{}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn enum_layout_and_discriminants_match_independent_compiler() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/enum-values/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("values.rs");
        std::fs::write(&source, format!("{ATTRS}\n{TYPES}\n{SOURCE}")).unwrap();
        let obj = dir.join("values.obj");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .arg(format!(
                    "-Zcodegen-backend={}",
                    root.join("target/debug/forge_rustc.dll").display()
                ))
                .args([
                    "--edition=2024",
                    "--crate-type=lib",
                    "-C",
                    "panic=abort",
                    "-C",
                    &format!("opt-level={opt}"),
                ])
                .arg(format!("--emit=obj={}", obj.display()))
                .arg(source),
        );
        let driver = dir.join("driver.rs");
        std::fs::write(&driver, format!("{TYPES}\n{DRIVER}")).unwrap();
        let exe = dir.join("driver.exe");
        checked(
            Command::new("rustc")
                .current_dir(&dir)
                .args(["--edition=2024", "-C", "opt-level=2", "-C"])
                .arg(format!("link-arg={}", obj.display()))
                .arg(driver)
                .arg("-o")
                .arg(&exe),
        );
        checked(&mut Command::new(exe));
    }
}

const ATTRS: &str = r#"
#![no_std]
#![feature(core_intrinsics, custom_mir)]
#![allow(internal_features)]
"#;
const TYPES: &str = r#"
#![feature(pattern_types, pattern_type_macro)]
#![allow(internal_features)]
#[derive(Clone,Copy,Debug,PartialEq)] #[repr(C,u8)]
pub enum Mixed { A(u8,u64), B(u64,u8), C(u16,[u8;3],u32) }
#[derive(Clone,Copy,Debug,PartialEq)] #[repr(i8)]
pub enum Signed { A=-127, B=91 }
#[derive(Clone,Copy)] #[repr(i16)] pub enum Single { A=-301 }
#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Niche { Value(core::num::NonZeroU8), Empty }
#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Nested { First(Mixed), Second(u8,(u32,u16)), Last }
#[derive(Clone,Copy,Debug,PartialEq)] #[repr(C)]
pub struct LatePayload(pub u32, pub core::num::NonZeroU32);
#[derive(Clone,Copy,Debug,PartialEq)]
pub enum Late { Empty, Value(LatePayload) }
#[derive(Clone,Copy)] #[repr(transparent)]
pub struct Valid(core::pattern_type!(u8 is 2..=253));
impl Valid {
 pub unsafe fn new(v:u8)->Self { unsafe{core::mem::transmute(v)} }
 pub fn get(self)->u8 { unsafe{core::mem::transmute(self)} }
}
#[derive(Clone,Copy)]
pub enum Wrap { Payload(Valid), A, B, C, D }
"#;
const SOURCE: &str = r#"
use core::intrinsics::mir::*;
#[unsafe(no_mangle)] pub unsafe extern "C" fn late(p:*const Late)->u32 { unsafe {
 match &*p {Late::Empty=>0,Late::Value(LatePayload(a,b))=>a.wrapping_add(b.get())}
}}
#[unsafe(no_mangle)] pub unsafe extern "C" fn make_wrap(p:*mut Wrap,k:u8) { unsafe {
 *p=match k {0=>Wrap::Payload(Valid::new(153)),1=>Wrap::A,2=>Wrap::B,3=>Wrap::C,_=>Wrap::D};
}}
#[unsafe(no_mangle)] pub unsafe extern "C" fn read_wrap(p:*const Wrap)->u8 { unsafe {
 match &*p {Wrap::Payload(v)=>v.get(),Wrap::A=>1,Wrap::B=>2,Wrap::C=>3,Wrap::D=>4}
}}
#[unsafe(no_mangle)] pub unsafe extern "C" fn make_mixed(p:*mut Mixed,k:u8,x:u64) { unsafe {
 *p=match k {0=>Mixed::A(13,x),1=>Mixed::B(x,231),_=>Mixed::C(0x3456,[9,8,7],x as u32)};
}}
#[unsafe(no_mangle)] pub unsafe extern "C" fn read_mixed(p:*const Mixed)->u64 { unsafe {match &*p {
 Mixed::A(a,b)=>(*a as u64)+*b,
 Mixed::B(a,b)=>*a+(*b as u64),
 Mixed::C(a,b,c)=>(*a as u64)+(b[0] as u64)+(b[1] as u64)+(b[2] as u64)+(*c as u64),
}}}
#[unsafe(no_mangle)] pub unsafe extern "C" fn nested(p:*const Nested)->u64 { unsafe {match &*p {
 Nested::First(Mixed::B(a,b))=>*a+*b as u64,
 Nested::Second(a,(b,c))=>*a as u64+*b as u64+*c as u64,
 _=>17,
}}}
#[unsafe(no_mangle)] pub unsafe extern "C" fn signed_value(p:*const Signed)->i32 { unsafe{*p as i32} }
#[unsafe(no_mangle)] pub extern "C" fn single_value()->i32 { Single::A as i32 }
#[unsafe(no_mangle)] pub unsafe extern "C" fn make_niche(p:*mut Niche,k:u8) { unsafe {
 *p=if k==0 {Niche::Empty} else {Niche::Value(core::num::NonZeroU8::new_unchecked(k))};
}}
#[unsafe(no_mangle)] pub unsafe extern "C" fn read_niche(p:*const Niche)->u8 { unsafe {
 match &*p {Niche::Empty=>0,Niche::Value(x)=>x.get()}
}}
// runtime MIR 阻止优化器消除 SetDiscriminant，直接验证此语句的生成路径。
#[custom_mir(dialect="runtime",phase="optimized")]
#[unsafe(no_mangle)] pub unsafe extern "C" fn set_signed(p:*mut Signed) {
 mir! { { SetDiscriminant(*p,1); Return() } }
}
#[custom_mir(dialect="runtime",phase="optimized")]
#[unsafe(no_mangle)] pub unsafe extern "C" fn set_niche(p:*mut Niche) {
 mir! { { SetDiscriminant(*p,1); Return() } }
}
#[custom_mir(dialect="runtime",phase="optimized")]
#[unsafe(no_mangle)] pub unsafe extern "C" fn single_discriminant(p:*const Single)->i16 {
 mir! { { RET=Discriminant(*p); Return() } }
}
"#;
const DRIVER: &str = r#"
unsafe extern "C" {
 fn late(p:*const Late)->u32; fn make_wrap(p:*mut Wrap,k:u8); fn read_wrap(p:*const Wrap)->u8;
 fn make_mixed(p:*mut Mixed,k:u8,x:u64); fn read_mixed(p:*const Mixed)->u64;
 fn nested(p:*const Nested)->u64;
 fn signed_value(p:*const Signed)->i32; fn single_value()->i32;
 fn make_niche(p:*mut Niche,k:u8); fn read_niche(p:*const Niche)->u8;
 fn set_signed(p:*mut Signed); fn set_niche(p:*mut Niche); fn single_discriminant(p:*const Single)->i16;
}
fn main(){unsafe{
 assert_eq!(core::mem::size_of::<Wrap>(),1,"probe must use a wrapping byte niche");
 assert_eq!(core::mem::size_of::<Late>(),8,"probe must place niche in the second u32");
 let mut niche_bytes=[0u8;4];
 assert_eq!(late(&Late::Empty),0);
 assert_eq!(late(&Late::Value(LatePayload(0,core::num::NonZeroU32::new(57).unwrap()))),57);
 for k in 0..5 {
  let expected=match k{0=>Wrap::Payload(Valid::new(153)),1=>Wrap::A,2=>Wrap::B,3=>Wrap::C,_=>Wrap::D};
  if k!=0 { niche_bytes[(k-1) as usize]=core::ptr::addr_of!(expected).cast::<u8>().read(); }
  let mut value=(Wrap::A,0xa7u8); make_wrap(&mut value.0,k);
  let actual=match value.0 {Wrap::Payload(v)=>v.get(),Wrap::A=>1,Wrap::B=>2,Wrap::C=>3,Wrap::D=>4};
  assert_eq!(actual,if k==0{153}else{k}); assert_eq!(value.1,0xa7);
  assert_eq!(read_wrap(&expected),if k==0{153}else{k});
 }
 niche_bytes.sort(); assert_eq!(niche_bytes,[0,1,254,255]);
 for k in 0..3 {
  let x=0x123456u64;
  let expected=match k{0=>Mixed::A(13,x),1=>Mixed::B(x,231),_=>Mixed::C(0x3456,[9,8,7],x as u32)};
  let mut value=core::mem::MaybeUninit::<Mixed>::uninit();
  make_mixed(value.as_mut_ptr(),k,x); assert_eq!(value.assume_init(),expected);
  let sum=match expected{Mixed::A(a,b)=>a as u64+b,Mixed::B(a,b)=>a+b as u64,Mixed::C(a,b,c)=>a as u64+b.iter().map(|v|*v as u64).sum::<u64>()+c as u64};
  assert_eq!(read_mixed(&expected),sum);
 }
 assert_eq!(nested(&Nested::First(Mixed::B(0x1122334455667788,53))),0x1122334455667788+53);
 assert_eq!(nested(&Nested::Second(11,(0x12345678,0x3210))),11+0x12345678+0x3210);
 assert_eq!(signed_value(&Signed::A),-127); assert_eq!(signed_value(&Signed::B),91);
 assert_eq!(single_value(),-301); assert_eq!(single_discriminant(&Single::A),-301);
 let mut signed=(Signed::A,0xa7u8); set_signed(&mut signed.0); assert_eq!(signed,(Signed::B,0xa7));
 for k in [0u8,1,127,255] {
  let expected=if k==0{Niche::Empty}else{Niche::Value(core::num::NonZeroU8::new(k).unwrap())};
  let mut value=(Niche::Empty,0xb9u8); make_niche(&mut value.0,k);
  assert_eq!(value,(expected,0xb9)); assert_eq!(read_niche(&expected),k);
  set_niche(&mut value.0); assert_eq!(value,(Niche::Empty,0xb9));
 }
}}
"#;
