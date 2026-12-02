#include "shape.h"
extern void report(const char *);
alignas(Hvas) unsigned char seen[sizeof(Pair)], reply[sizeof(Pair)];
unsigned int selected;
static unsigned int failures;
/* 每次调用的实参和回复均不同；检查所有字节并单独确认回调身份，避免恒等回环或硬编码回调假通过。
 */
static void prepare(void *input, void *result, unsigned int salt) {
  unsigned char *s = input, *d = result;
  for (unsigned i = 0; i < sizeof(Pair); ++i) {
    s[i] = (unsigned char)(17 * i + salt);
    reply[i] = (unsigned char)(239 - 13 * i - salt);
    seen[i] = (unsigned char)~s[i];
    d[i] = (unsigned char)~reply[i];
  }
  selected = 0;
}
static void check(const char *shape, const char *path, const void *input,
                  const void *result, unsigned int expected, unsigned salt) {
  const unsigned char *s = input, *d = result;
  unsigned arg = 1, ret = 1;
  for (unsigned i = 0; i < sizeof(Pair); ++i) {
    const unsigned char a = (unsigned char)(17 * i + salt),
                        b = (unsigned char)(239 - 13 * i - salt);
    arg &= seen[i] == a && s[i] == a;
    ret &= d[i] == b && reply[i] == b;
  }
  failures |= !arg || !ret || selected != expected;
  report(shape);
  report(path);
  report(arg ? " arg=ok" : " arg=bad");
  report(ret ? " return=ok" : " return=bad");
  report(selected == expected ? " callee=ok\n" : " callee=bad\n");
}
/* 单独启动一个用例时，只执行被选中的那条调用。这样一个进程未正常返回，
 * 也不会遮住后续形状、反向调用或第二个回调的独立结果。 */
#define SHAPE_CASES(k, T)                                                      \
  {                                                                            \
    T s, d;                                                                    \
    if (wanted == current++) {                                                 \
      prepare(&s, &d, salt);                                                   \
      direct_##k(&s, &d);                                                      \
      check(#T, "/direct", &s, &d, 1, salt);                                   \
      return failures ? 17 : 0;                                                \
    }                                                                          \
    if (wanted == current++) {                                                 \
      prepare(&s, &d, salt);                                                   \
      pointer_##k(&s, &d, recv_##k);                                           \
      check(#T, "/pointer-first", &s, &d, 1, salt);                            \
      return failures ? 17 : 0;                                                \
    }                                                                          \
    if (wanted == current++) {                                                 \
      prepare(&s, &d, salt);                                                   \
      pointer_##k(&s, &d, alt_##k);                                            \
      check(#T, "/pointer-second", &s, &d, 2, salt);                           \
      return failures ? 17 : 0;                                                \
    }                                                                          \
  }
int run_hva_case(unsigned wanted) {
  unsigned current = 0, salt = 8 + wanted;
  failures = 0;
  SHAPES(SHAPE_CASES)
  return 64;
}
/* 裸机入口仍须执行完整集合；64 只表示用例编号越界。 */
int entry(void) {
  int bad = 0;
  for (unsigned i = 0;; ++i) {
    int code = run_hva_case(i);
    if (code == 64)
      return bad;
    if (code)
      bad = code;
  }
}
