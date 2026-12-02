/* 无 libc 的 Linux 子进程：从 init 传入用例编号；write 和 exit
 * 由目标启动代码提供。 */
#include <stddef.h>
#include <stdint.h>
extern long hva_write(unsigned long, const void *, size_t);
extern int run_hva_case(unsigned);
void report(const char *s) {
  size_t n = 0;
  while (s[n])
    ++n;
  while (n) {
    long written = hva_write(1, s, n);
    if (written <= 0)
      __builtin_trap();
    s += written;
    n -= (size_t)written;
  }
}
int hva_linux_entry(uintptr_t argc, char **argv) {
  if (argc != 2 || argv[1][0] < '0' || argv[1][0] > '9' || argv[1][1])
    return 64;
  report("BEGIN\n");
  return run_hva_case((unsigned)(argv[1][0] - '0'));
}
