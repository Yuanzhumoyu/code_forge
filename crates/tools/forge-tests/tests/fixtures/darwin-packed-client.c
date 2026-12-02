/* 客户端不复算 ABI 校验值；它把 entry() 的完整返回值交给外部预期逐位比对。 */
#include <stdio.h>
#include <string.h>

extern unsigned long long entry(void);

int main(int argc, char **argv) {
    if (argc != 2) return 64;
    char actual[17];
    if (snprintf(actual, sizeof actual, "%016llx", entry()) != 16) return 65;
    if (puts(actual) == EOF) return 66;
    return strcmp(actual, argv[1]) == 0 ? 0 : 1;
}
