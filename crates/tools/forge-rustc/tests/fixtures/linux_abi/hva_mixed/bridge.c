#include "shape.h"
/* 链接清单显式连接两侧。输入端使用调用方的按值类型，输出端使用接收方的
 * 按值类型；中间的两个指针不解释寄存器载体或宿主端序。 */
#ifdef BRIDGE_IN
#define ADAPT(k, T)                                                            \
  extern void route_##k(const T *, T *);                                       \
  T __wrap_##k(T a) {                                                          \
    T result;                                                                  \
    route_##k(&a, &result);                                                    \
    return result;                                                             \
  }
#else
#define ADAPT(k, T)                                                            \
  extern T __real_##k(T);                                                      \
  void enter_##k(const T *src, T *dst) { *dst = __real_##k(*src); }
#endif
#define BOTH(k, T) ADAPT(recv_##k, T) ADAPT(alt_##k, T)
SHAPES(BOTH)
