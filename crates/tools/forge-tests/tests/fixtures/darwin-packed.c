/* 独立 C23 参数区：小整数只有命名参数不经默认提升。所有参数参与有序校验，
 * 不能靠交换两个 byte、漏掉最高位、把 unsigned 读成指针大小等错误凑齐和。 */
#include <stdarg.h>
typedef unsigned long long U;
#define PARAMS U a,U b,U c,U d,U e,U f,U g,U h,unsigned char i,unsigned char j
#ifdef FORGE_RECEIVES
extern U forge(PARAMS,...);
U entry(void) { return forge(1,2,3,4,5,6,7,8,0x91,0xb6,0xe3a5f089U,0x1177aabbccdd9922ULL); }
#else
U native(PARAMS,...) {
    va_list ap;
    va_start(ap);
    U k=va_arg(ap,unsigned), l=va_arg(ap,U);
    va_end(ap);
    U args[]={a,b,c,d,e,f,g,h,i,j,k,l};
    U r=1;
    for(unsigned n=0;n<sizeof(args)/sizeof(args[0]);n++) r=r*33+args[n];
    return r;
}
extern U forge(void);
U entry(void) { return forge(); }
#endif
