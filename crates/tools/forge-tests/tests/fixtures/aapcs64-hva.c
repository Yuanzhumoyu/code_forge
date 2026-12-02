/* 独立 C 定义：不从 Forge 的规则、寄存器表或 LLVM IR 生成类型。 */
typedef unsigned int U4 __attribute__((vector_size(16)));
typedef float F4 __attribute__((vector_size(16)));
typedef unsigned int U2 __attribute__((vector_size(8)));
typedef unsigned short S4 __attribute__((vector_size(8)));
typedef struct { U4 a, b; } Pair;
typedef struct { U4 a; F4 b; } DifferentLanes;
typedef struct { struct { U2 a[2]; } inner; S4 b[2]; } NestedFour;
typedef SHAPE T;
typedef unsigned char Byte;

#ifdef HVA_VARIADIC
/* 前缀只改变 AAPCS64 的 SIMD 游标。由独立 Clang 用 C 源类型完成整组分类。 */
typedef unsigned long long I;
#ifdef FORGE_RECEIVES
extern void forge(T *, double *, I *, PREFIX, ...);
#else
__attribute__((noinline)) void native(T *seen, double *next_fp, I *next_gp, PREFIX, ...) {
    __builtin_va_list ap;
    __builtin_va_start(ap, LAST);
    *seen = __builtin_va_arg(ap, T);
    *next_fp = __builtin_va_arg(ap, double);
    *next_gp = __builtin_va_arg(ap, I);
    __builtin_va_end(ap);
}
extern void forge(const T *, T *, double *, I *);
#endif

I entry(void) {
    T arg, seen;
    for (unsigned k = 0; k < 2; ++k) {
        double next_fp = 0;
        I next_gp = 0;
        for (unsigned i = 0; i < sizeof(T); ++i) {
            ((Byte *)&arg)[i] = (Byte)(7 + i*19 + k*23);
            ((Byte *)&seen)[i] = 0;
        }
#ifdef FORGE_RECEIVES
        forge(&seen, &next_fp, &next_gp, VALUES, arg, -75.25, 0x0123456789abcdefULL);
#else
        forge(&arg, &seen, &next_fp, &next_gp);
#endif
        for (unsigned i = 0; i < sizeof(T); ++i)
            if (((Byte *)&seen)[i] != (Byte)(7 + i*19 + k*23)) return 2;
        if (next_fp != -75.25) return 3;
        if (next_gp != 0x0123456789abcdefULL) return 4;
    }
    return 1;
}
#else
#ifdef FORGE_RECEIVES
extern T forge(T, T *, const T *);
#else
__attribute__((noinline)) T native(T arg, T *seen, const T *reply) {
    *seen = arg;
    return *reply;
}
extern void forge(const T *, T *, const T *, T *);
#endif

unsigned long long entry(void) {
    T arg, seen, reply, got;
    /* 实参与返回使用不同的逐字节序列；观察通道不共享内存，即使两边都把寄存器交换，
       也不能像简单恒等回环那样抵消。两次更换输入，拒绝只返回首次观测的实现。 */
    for (unsigned k = 0; k < 2; ++k) {
        for (unsigned i = 0; i < sizeof(T); ++i) {
            ((Byte *)&arg)[i] = (Byte)(3 + 17*i + 31*k);
            ((Byte *)&reply)[i] = (Byte)(251 - 13*i - 29*k);
            ((Byte *)&seen)[i] = ((Byte *)&got)[i] = 0;
        }
#ifdef FORGE_RECEIVES
        got = forge(arg, &seen, &reply);
#else
        forge(&arg, &seen, &reply, &got);
#endif
        for (unsigned i = 0; i < sizeof(T); ++i) {
            if (((Byte *)&seen)[i] != (Byte)(3 + 17*i + 31*k)) return 2;
            if (((Byte *)&got)[i] != (Byte)(251 - 13*i - 29*k)) return 3;
        }
    }
    return 1;
}
#endif /* HVA_VARIADIC */
