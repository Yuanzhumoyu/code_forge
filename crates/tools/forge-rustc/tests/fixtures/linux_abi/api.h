#include <stdint.h>
typedef struct { double float_value; uint64_t integer; } Mixed;
typedef struct { uint64_t a, b, c; } Triple;
typedef struct { double a, b, c, d; } Hfa;
Mixed abi_mixed(Mixed, uint64_t, double);
__uint128_t abi_wide(__uint128_t);
Triple abi_triple(double, uint64_t);
Hfa abi_hfa(Hfa, double);
double abi_stack(uint64_t, double, uint64_t, double, uint64_t, double, uint64_t, double,
    uint64_t, double, uint64_t, double, uint64_t, double, uint64_t, double,
    uint64_t, double, uint64_t, double);
double abi_nested_variadic(void);
uint64_t abi_leaf(uint64_t);
double abi_variadic(uint32_t, ...);
