#![no_std]
#![feature(core_intrinsics)]
#![allow(internal_features)]

macro_rules! fma {
    ($name:ident, $ty:ty, $intrinsic:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $name(input: *const $ty, output: *mut $ty) {
            unsafe {
                output.write(core::intrinsics::$intrinsic(
                    input.read(),
                    input.add(1).read(),
                    input.add(2).read(),
                ));
            }
        }
    };
}

fma!(fma_f32, f32, fma);
fma!(fma_f64, f64, fma);
fma!(fmuladd_f32, f32, fmuladd);
fma!(fmuladd_f64, f64, fmuladd);
