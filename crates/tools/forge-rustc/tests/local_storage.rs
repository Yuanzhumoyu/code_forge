//! 独立 LLVM 驱动检查保护页上的精确访问及跨调用的高对齐局部对象。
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
fn scalar_storage_at_page_boundary_and_compact_stack() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap();
    for opt in [0, 2] {
        let dir = root.join(format!("target/local-storage/o{opt}"));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("storage.rs");
        std::fs::write(&source, SOURCE).unwrap();
        let obj = dir.join("storage.obj");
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
                    "debuginfo=2",
                    "-C",
                    &format!("opt-level={opt}"),
                ])
                .arg(format!("--emit=obj={}", obj.display()))
                .arg(source),
        );
        let driver = dir.join("driver.rs");
        std::fs::write(&driver, DRIVER).unwrap();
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
const SOURCE: &str = r#"
#![no_std]
#![feature(core_intrinsics)]
#![allow(internal_features)]
#[repr(align(64))] pub struct Aligned64([u8;17]);
#[repr(align(256))] pub struct Aligned256([u8;33]);
#[repr(align(32))] pub struct AlignedZst;
unsafe extern "C" { fn inspect_locals(a:*mut u8,b:*mut u8,z:*const u8)->u32; }
#[unsafe(no_mangle)] pub extern "C" fn aligned_locals()->u32 {
 let mut local64=Aligned64([11;17]);
 let mut local256=Aligned256([13;33]);
 let zst=AlignedZst;
 let status=unsafe { inspect_locals(local64.0.as_mut_ptr(),local256.0.as_mut_ptr(),(&zst as *const AlignedZst).cast()) };
 status + local64.0[0] as u32 + local64.0[16] as u32 + local256.0[0] as u32 + local256.0[32] as u32
}
#[unsafe(no_mangle)] pub unsafe extern "C" fn read_bool(p: *const bool)->u8 { unsafe { *p as u8 } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn write_bool(p: *mut bool,x:u32) { unsafe { *p = x != 0; } }
#[repr(u8)] pub enum Tiny { A=7, B=193 }
#[repr(u16)] pub enum Tag16 { A=0x101, B=0xf001 }
#[unsafe(no_mangle)] pub unsafe extern "C" fn write_tiny(p:*mut Tiny,x:u8) { unsafe { *p=if x==0 {Tiny::A} else {Tiny::B}; } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn read_tiny(p:*const Tiny)->u32 { match unsafe{&*p} {Tiny::A=>11,Tiny::B=>29} }
#[unsafe(no_mangle)] pub unsafe extern "C" fn write_tag16(p:*mut Tag16,x:u8) { unsafe { *p=if x==0 {Tag16::A} else {Tag16::B}; } }
#[unsafe(no_mangle)] pub unsafe extern "C" fn read_tag16(p:*const Tag16)->u32 { match unsafe{&*p} {Tag16::A=>31,Tag16::B=>47} }
#[inline(never)] fn inner(a:bool,b:u8,c:u16,d:Option<u8>)->u32 {
    let pair=b.overflowing_add(19);
    (a as u32)*100000 + (pair.1 as u32)*10000 + pair.0 as u32 + c as u32 + d.unwrap() as u32
}
#[unsafe(no_mangle)] pub extern "C" fn compact(x:u8)->u32 { inner(x!=0,x,0x3456,Some(211)) }
// 显式调用 intrinsic，避免 MIR 优化把探针改写为其他交换路径。
#[unsafe(no_mangle)] pub unsafe extern "C" fn swap_exact(a:*mut u8,b:*mut u8,n:usize) { unsafe {
 match n {
  0=>core::intrinsics::typed_swap_nonoverlapping(a.cast::<()>(),b.cast::<()>()),
  1=>core::intrinsics::typed_swap_nonoverlapping(a,b),
  3=>core::intrinsics::typed_swap_nonoverlapping(a.cast::<[u8;3]>(),b.cast::<[u8;3]>()),
  4=>core::intrinsics::typed_swap_nonoverlapping(a.cast::<u32>(),b.cast::<u32>()),
  9=>core::intrinsics::typed_swap_nonoverlapping(a.cast::<[u8;9]>(),b.cast::<[u8;9]>()),
  _=>{}
 }
}}
"#;
const DRIVER: &str = r#"
unsafe extern "C" {
 fn aligned_locals()->u32;
 fn read_bool(p:*const u8)->u8; fn write_bool(p:*mut u8,x:u32); fn compact(x:u8)->u32;
 fn write_tiny(p:*mut u8,x:u8); fn read_tiny(p:*const u8)->u32;
 fn write_tag16(p:*mut u8,x:u8); fn read_tag16(p:*const u8)->u32;
 fn swap_exact(a:*mut u8,b:*mut u8,n:usize);
}
// 由 LLVM 编译的观察方，不能与被测后端共享错误的槽布局。失败码跨 FFI 返回。
#[unsafe(no_mangle)] pub unsafe extern "C" fn inspect_locals(a:*mut u8,b:*mut u8,z:*const u8)->u32 { unsafe {
 let (aa,bb)=(a as usize,b as usize);
 if aa%64!=0 || bb%256!=0 || z as usize%32!=0 || !(aa+64<=bb || bb+256<=aa) { return 1000; }
 if *a!=11 || *a.add(16)!=11 || *b!=13 || *b.add(32)!=13 { return 2000; }
 *a=41; *a.add(16)=42; *b=43; *b.add(32)=44;
 0
}}
#[link(name="kernel32")] unsafe extern "system" {
 fn VirtualAlloc(p:*mut u8,n:usize,flags:u32,protect:u32)->*mut u8;
 fn VirtualFree(p:*mut u8,n:usize,flags:u32)->i32;
 fn VirtualProtect(p:*mut u8,n:usize,protect:u32,old:*mut u32)->i32;
}
fn main(){unsafe{
 assert_eq!(aligned_locals(),170);
 let p=VirtualAlloc(core::ptr::null_mut(),8192,0x3000,4); assert!(!p.is_null());
 let mut old=0; assert_ne!(VirtualProtect(p.add(4096),4096,1,&mut old),0);
 for x in [0u8,1,237,255] {
  p.add(4094).write(0xa7); p.add(4095).write((x!=0) as u8);
  assert_eq!(read_bool(p.add(4095)),(x!=0) as u8);
  write_bool(p.add(4095),x as u32); assert_eq!(*p.add(4095),(x!=0) as u8); assert_eq!(*p.add(4094),0xa7);
  write_tiny(p.add(4095),x); assert_eq!(*p.add(4095),if x==0{7}else{193});
  assert_eq!(read_tiny(p.add(4095)),if x==0{11}else{29});
  p.add(4093).write(0xa7); write_tag16(p.add(4094),x);
  assert_eq!(core::ptr::read_unaligned(p.add(4094).cast::<u16>()),if x==0{0x101}else{0xf001});
  assert_eq!(read_tag16(p.add(4094)),if x==0{31}else{47}); assert_eq!(*p.add(4093),0xa7);
  let pair=x.overflowing_add(19);
  assert_eq!(compact(x),(x!=0) as u32*100000+pair.1 as u32*10000+pair.0 as u32+0x3456+211);
 }
 let q=VirtualAlloc(core::ptr::null_mut(),8192,0x3000,4); assert!(!q.is_null());
 assert_ne!(VirtualProtect(q.add(4096),4096,1,&mut old),0);
 for n in [0,1,3,4,9] {
  let a=p.add(4096-n); let b=q.add(4096-n);
  a.sub(1).write(0xa7); b.sub(1).write(0xb9);
  for i in 0..n { a.add(i).write(11+i as u8); b.add(i).write(211-i as u8); }
  swap_exact(a,b,n);
  for i in 0..n { assert_eq!(*a.add(i),211-i as u8); assert_eq!(*b.add(i),11+i as u8); }
  assert_eq!(*a.sub(1),0xa7); assert_eq!(*b.sub(1),0xb9);
 }
 assert_ne!(VirtualFree(q,0,0x8000),0); assert_ne!(VirtualFree(p,0,0x8000),0);
}}
"#;
