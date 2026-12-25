/* S3 内核:simple_add —— 与 simple_add.rs 逐位等价(纯 uint64_t 运算,
 * 环绕语义由无符号类型保证);协议见 .rs 文件头注释。 */

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

#ifdef _WIN32
#include <windows.h>
static uint64_t now_ns(void) {
    LARGE_INTEGER freq, counter;
    QueryPerformanceFrequency(&freq);
    QueryPerformanceCounter(&counter);
    return (uint64_t)(counter.QuadPart * 1000000000ULL / (uint64_t)freq.QuadPart);
}
#else
#include <time.h>
static uint64_t now_ns(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}
#endif

#define ITERS 1000000ULL

__attribute__((noinline)) static uint64_t core(uint64_t acc, uint64_t x) {
    return acc + x;
}

int main(int argc, char **argv) {
    uint64_t x = (argc > 1) ? strtoull(argv[1], NULL, 10) : 42ULL;
    /* 经 volatile 函数指针调用:阻止跨过程分析把小函数克隆/内联进循环,
     * 与 simple_add.rs 的 black_box 等价。 */
    uint64_t (*volatile core_fn)(uint64_t, uint64_t) = core;
    uint64_t acc = 0;
    uint64_t start = now_ns();
    for (uint64_t it = 0; it < ITERS; it++) {
        acc = core_fn(acc, x);
    }
    uint64_t elapsed = now_ns() - start;
    printf("checksum=%llu\n", (unsigned long long)acc);
    fprintf(stderr, "time_ns=%llu\n", (unsigned long long)elapsed);
    return 0;
}
