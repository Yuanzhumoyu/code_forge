// 由独立 LLVM C 客户端检查数据地址及写后的可见性。两个动态库各自拥有一份定义。
// Windows 的控制实验需要显式导入数据；Mach-O 由链接器生成相应的导入槽。
#ifdef _WIN32
#define IMPORT __declspec(dllimport)
#else
#define IMPORT
#endif

typedef unsigned long long Word;
extern IMPORT Word LOCAL_WORD;
extern IMPORT Word FOREIGN_WORD;
extern Word *local_address(void);
extern Word *external_address(void);
extern Word read_external(void);
extern void write_local(Word);

int main(void) {
    if (local_address() != &LOCAL_WORD) return 11;
    if (external_address() != &FOREIGN_WORD) return 12;
    if (LOCAL_WORD != 0x13572acb6489fd10ULL) return 13;
    if (read_external() != 0xdef001372468abc9ULL) return 14;
    FOREIGN_WORD = 0xc0e21b3739a51d08ULL;
    if (read_external() != 0xc0e21b3739a51d08ULL) return 15;
    write_local(0x89c45a1efed23076ULL);
    if (LOCAL_WORD != 0x89c45a1efed23076ULL) return 16;
    if (FOREIGN_WORD != 0xc0e21b3739a51d08ULL) return 17;
    return 0;
}
