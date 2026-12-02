/* 独立的 C23 调用端和取参端。交叉编译仅证明目标 ABI，不代表在 macOS 执行。
 * 例如：clang --target=arm64-apple-darwin -std=c23 -Wall -Werror -O2 -ffreestanding -c ...
 * 用 va_start(ap) 而非 C17 的 va_start(ap, byte)：最后一个命名 byte 不满足默认提升条件。 */
#include <stdarg.h>

typedef unsigned long long U;
typedef unsigned char B;
typedef unsigned __int128 Wide;
typedef struct { double a, b, c, d; } H;
typedef struct { U a, b, c, d; } Big;

#define NAMED U a, U b, U c, U d, U e, U f, U g, U h, B i, B j
extern U receive(NAMED, ...);
U send(void) { return receive(1, 2, 3, 4, 5, 6, 7, 8, 17, 34, (unsigned)51, (U)68); }
__attribute__((noinline)) U receive(NAMED, ...) {
    va_list ap;
    va_start(ap);
    U k = va_arg(ap, unsigned);
    U l = va_arg(ap, U);
    va_end(ap);
    return i + j + k + l;
}
Wide odd_pair(U a, Wide b, U c) { return b; }

extern U any(int tag, ...);
U issue(H h, Big b, Wide w) { return any(1, (U)17, w, h, b); }
U consume(int tag, ...) {
    va_list ap;
    va_start(ap);
    U first = va_arg(ap, U);
    Wide wide = va_arg(ap, Wide);
    H h = va_arg(ap, H);
    Big b = va_arg(ap, Big);
    va_end(ap);
    return first + (U)(wide >> 64) + (U)h.d + b.d;
}
