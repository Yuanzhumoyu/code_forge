#include "api.h"
Mixed abi_mixed(Mixed value, uint64_t integer, double float_value) {
    return (Mixed){value.float_value + float_value, value.integer + integer};
}
__uint128_t abi_wide(__uint128_t value) {
    return value ^ (((__uint128_t)0x123456789abcdef0ULL << 64) | 0xfedcba9876543210ULL);
}
Triple abi_triple(double float_value, uint64_t integer) {
    uint64_t leaf = abi_leaf(integer);
    return (Triple){(uint64_t)float_value, integer, leaf};
}
Hfa abi_hfa(Hfa value, double extra) {
    return (Hfa){value.a + extra, value.b + extra, value.c + extra, value.d + extra};
}
double abi_stack(uint64_t a, double b, uint64_t c, double d, uint64_t e, double f,
    uint64_t g, double h, uint64_t i, double j, uint64_t k, double l,
    uint64_t m, double n, uint64_t o, double p, uint64_t q, double r, uint64_t s, double t) {
    return a + 2*c + 3*e + 4*g + 5*i + 6*k + 7*m + 8*o + 9*q + 10*s
        + b + 2*d + 3*f + 4*h + 5*j + 6*l + 7*n + 8*p + 9*r + 10*t;
}
double abi_nested_variadic(void) {
    return abi_variadic(10, (uint64_t)1, 1.5, (uint64_t)2, 2.5, (uint64_t)3, 3.5,
        (uint64_t)4, 4.5, (uint64_t)5, 5.5, (uint64_t)6, 6.5, (uint64_t)7, 7.5,
        (uint64_t)8, 8.5, (uint64_t)9, 9.5, (uint64_t)10, 10.5);
}
