/* 使用 Clang 的标准 Neon 头，与 Rust 端独立声明同一源对象；不是边界适配器。 */
#include <arm_neon.h>
#ifdef SIGNED_MEMBER
typedef int32x4_t Second;
#else
typedef uint32x4_t Second;
#endif
typedef struct { uint32x4_t first; Second second; } Pair;
_Static_assert(sizeof(Pair) == 32 && _Alignof(Pair) == 16, "AAPCS64 Pair layout");

void consume(Pair pair, Pair *out) { *out = pair; }
Pair produce(const Pair *input) { return *input; }
