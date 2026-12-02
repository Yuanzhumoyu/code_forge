/* Linux 进程出口与裸机壳都调用同一个逐字节检查函数。返回 0 也不是通过。
   先报告进入，再报告结果；异常退出不能冒充返回值不符。 */
extern unsigned long long entry(void);
extern long hva_write(long, const void *, unsigned long);
long hva_linux_entry(void) {
    if (hva_write(1, "BEGIN\n", 6) != 6) return 18;
    unsigned long long code = entry();
    char line[] = "HVA ?\n";
    if (code < 10) line[4] = (char)('0' + code);
    if (hva_write(1, line, sizeof(line) - 1) != sizeof(line) - 1) return 18;
    return code == 1 ? 0 : 17;
}
