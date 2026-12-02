#include <stdint.h>
extern uint32_t abi_probe(void);
extern long linux_write(long, const void *, unsigned long);
extern long linux_uname(void *);
extern void linux_poweroff(void);
struct UtsName { char system[65], node[65], release[65], version[65], machine[65], domain[65]; };
static void write_text(const char *text) {
    unsigned long length = 0;
    while (text[length]) ++length;
    linux_write(1, text, length);
}
void linux_main(void) {
    struct UtsName identity;
    // uname 成功并确认 Linux，才执行 ABI 探针；串口结果和 QEMU 退出状态分别核对。
    if (linux_uname(&identity) || identity.system[0] != 'L' || identity.system[1] != 'i'
        || identity.system[2] != 'n' || identity.system[3] != 'u' || identity.system[4] != 'x'
        || identity.system[5]) {
        write_text("FORGE_LINUX_IDENTITY_FAILED\n");
    } else {
        write_text("FORGE_LINUX_KERNEL="); write_text(identity.release);
        write_text(" MACHINE="); write_text(identity.machine); write_text("\n");
        uint32_t code = abi_probe();
        char result[] = "FORGE_LINUX_ABI_RESULT=00000000\n";
        const char digits[] = "0123456789abcdef";
        for (unsigned i = 0; i < 8; ++i) result[23 + i] = digits[(code >> (28 - 4*i)) & 15];
        write_text(result);
    }
    linux_poweroff();
    for (;;) {}
}
