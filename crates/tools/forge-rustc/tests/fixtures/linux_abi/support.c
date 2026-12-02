#include "api.h"
#include <stdarg.h>
__attribute__((noinline)) uint64_t abi_leaf(uint64_t value) { return value + 1; }
double abi_variadic(uint32_t count, ...) {
    va_list arguments;
    va_start(arguments, count);
    double result = 0;
    for (uint32_t i = 1; i <= count; ++i) {
        uint64_t integer = va_arg(arguments, uint64_t);
        double floating = va_arg(arguments, double);
        result += i * integer + i * floating;
    }
    va_end(arguments);
    return result;
}
