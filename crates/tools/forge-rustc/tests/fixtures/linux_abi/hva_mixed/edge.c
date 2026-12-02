#include "shape.h"
/* 无标准库；memcpy 只跨越字节观察区，真正的被测调用按 C 聚合的值签名传递。 */
#ifdef CALLER
#define EDGE(k, T)                                                             \
  void direct_##k(const T *s, T *d) { *d = recv_##k(*s); }                     \
  void pointer_##k(const T *s, T *d, T (*f)(T)) { *d = f(*s); }
#else
#define RECEIVE(k, T, id)                                                      \
  T k(T a) {                                                                   \
    selected = id;                                                             \
    __builtin_memcpy(seen, &a, sizeof(a));                                     \
    T b;                                                                       \
    __builtin_memcpy(&b, reply, sizeof(b));                                    \
    return b;                                                                  \
  }
#define EDGE(k, T) RECEIVE(recv_##k, T, 1) RECEIVE(alt_##k, T, 2)
#endif
SHAPES(EDGE)
