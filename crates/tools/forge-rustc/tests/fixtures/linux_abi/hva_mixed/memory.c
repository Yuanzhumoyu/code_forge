/* 裸机没有
 * libc：只提供编译器可能为小对象拷贝发出的例程，不提供任何被测边界符号。 */
#include <stddef.h>
void *memcpy(void *dst, const void *src, size_t n) {
  volatile unsigned char *d = dst;
  const volatile unsigned char *s = src;
  for (size_t i = 0; i < n; ++i)
    d[i] = s[i];
  return dst;
}
void *memset(void *dst, int c, size_t n) {
  volatile unsigned char *d = dst;
  for (size_t i = 0; i < n; ++i)
    d[i] = (unsigned char)c;
  return dst;
}

#include <stdint.h>
/* 裸机运行时的 memmove
 * 只搬字节，不解释任何被测类型、寄存器或返回值。按目标地址宽度比较，
 * 目标起点落在源范围内且更高时倒序，否则正序；用差值而非源末端地址避免地址加法溢出。
 */
void *memmove(void *dst, const void *src, size_t n) {
  volatile unsigned char *d = dst;
  const volatile unsigned char *s = src;
  uintptr_t da = (uintptr_t)dst, sa = (uintptr_t)src;
  if (da > sa && da - sa < n) {
    while (n) {
      --n;
      d[n] = s[n];
    }
  } else {
    for (size_t i = 0; i < n; ++i)
      d[i] = s[i];
  }
  return dst;
}
