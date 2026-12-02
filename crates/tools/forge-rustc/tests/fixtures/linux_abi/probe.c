#include "api.h"
uint32_t abi_probe(void) {
    Mixed mixed = abi_mixed((Mixed){1.5, 17}, 25, 2.25);
    if (mixed.float_value != 3.75 || mixed.integer != 42) return 1;
    __uint128_t wide = ((__uint128_t)0xfedcba0123456789ULL << 64) | 0xabcdef9876543210ULL;
    if (abi_wide(wide) != (wide ^ (((__uint128_t)0x123456789abcdef0ULL << 64) | 0xfedcba9876543210ULL))) return 2;
    struct { uint64_t before; Triple value; uint64_t after; } guarded = {0x11223344, {0}, 0x55667788};
    guarded.value = abi_triple(71.0, 72);
    if (guarded.value.a != 71 || guarded.value.b != 72 || guarded.value.c != 73
        || guarded.before != 0x11223344 || guarded.after != 0x55667788) return 3;
    // volatile 保留真实间接调用，不能让独立编译器将它折回直接调用。
    Triple (*volatile indirect)(double, uint64_t) = abi_triple;
    Triple value = indirect(71.0, 72);
    if (value.a != 71 || value.b != 72 || value.c != 73) return 4;
    Hfa hfa = abi_hfa((Hfa){1.0, 2.0, 3.0, 4.0}, 0.5);
    if (hfa.a != 1.5 || hfa.b != 2.5 || hfa.c != 3.5 || hfa.d != 4.5) return 5;
    if (abi_stack(1, 1.5, 2, 2.5, 3, 3.5, 4, 4.5, 5, 5.5,
        6, 6.5, 7, 7.5, 8, 8.5, 9, 9.5, 10, 10.5) != 797.5) return 6;
    if (abi_nested_variadic() != 797.5) return 7;
    return 0;
}
