/* 独立的 Win64 二进制接口对照。每个角色单独编译，禁止 LTO。
 * 两个结构的 C 自然对齐均为 1；传值时由调用方建立的临时副本另有 16 字节下限。 */
typedef unsigned long long U;
typedef struct { unsigned char x[3]; } A;
typedef struct { unsigned char x[9]; } B;
_Static_assert(sizeof(A) == 3 && sizeof(B) == 9 && _Alignof(A) == 1 && _Alignof(B) == 1, "object layout");
#if HEAD == 2
#define PARAM U p,U q
#define WORDS 11,22
#define PREFIX_OK (p==11 && q==22)
#elif HEAD == 3
#define PARAM U p,U q,U r
#define WORDS 11,22,33
#define PREFIX_OK (p==11 && q==22 && r==33)
#else
#error HEAD must place the second pointer in R9 or on the stack
#endif
#define MISALIGNED 0xfefd11aa77115599ull
#define CORRUPT 0xfefdaabb11223344ull
#if defined(TYPED) || defined(PHYSICAL)
/* TYPED 按 C 语言收取结构。PHYSICAL 独立观察相同位置上的指针，不从 C 局部变量的地址推断入参地址。 */
#ifdef TYPED
U native(PARAM, A a, B b, U tail) { volatile unsigned char *x=a.x,*y=b.x;
#else
U native(PARAM, A *a, B *b, U tail) { volatile unsigned char *x=a->x,*y=b->x;
#ifdef RESIDUES
    (void)p; (void)q; (void)tail;
#if HEAD == 3
    (void)r;
#endif
    return 0x4d00 | (((__UINTPTR_TYPE__)x & 15) << 4) | ((__UINTPTR_TYPE__)y & 15);
#endif
    if (((__UINTPTR_TYPE__)x | (__UINTPTR_TYPE__)y) & 15) return MISALIGNED;
    if (x == y) return CORRUPT;
#endif
    if (!PREFIX_OK) return CORRUPT;
    U h=tail;
    for (unsigned i=0;i<3;i++) { U v=x[i]; h=33*h+v; x[i]=(unsigned char)~v; }
    for (unsigned i=0;i<9;i++) { U v=y[i]; h=33*h+v; y[i]=(unsigned char)~v; }
    return h;
}
#elif defined(CALLER)
extern U native(PARAM, A, B, U);
U forge(A *a,B *b,U tail) { return native(WORDS,*a,*b,tail); }
#elif defined(BAD_SECOND) || defined(ALIAS_SOURCE) || defined(EXPLICIT_COPIES)
extern U native(PARAM, A *, B *, U);
U forge(A *a,B *b,U tail) {
    _Alignas(16) A first=*a;
#ifdef BAD_SECOND
    /* 第一个副本正确，第二个指针仍指向完整、自然对齐、存活的 B 对象，但不满足二进制传值约束。 */
    _Alignas(16) struct { unsigned char pad; B value; } second={0,*b};
    return native(WORDS,&first,&second.value,tail);
#elif defined(EXPLICIT_COPIES)
    _Alignas(16) B second=*b;
    return native(WORDS,&first,&second,tail);
#else
    return native(WORDS,&first,b,tail);
#endif
}
#else
extern U forge(A *, B *, U);
int entry(void) {
    for (unsigned s=1;s<=5;s++) {
        _Alignas(16) A a; _Alignas(16) B b;
        U tail=0x97cae15dbac04175ull+s,expected=tail;
        for(unsigned i=0;i<3;i++){ a.x[i]=(unsigned char)(s*7+i*29); expected=expected*33+a.x[i]; }
        for(unsigned i=0;i<9;i++){ b.x[i]=(unsigned char)(s*37+i*5); expected=expected*33+b.x[i]; }
        U got=forge(&a,&b,tail);
#ifdef READ_RESIDUES
        return (int)got;
#endif
        if(got==MISALIGNED) return 41;
        if(got!=expected) return 42;
        for(unsigned i=0;i<3;i++) if(a.x[i]!=(unsigned char)(s*7+i*29)) return 43;
        for(unsigned i=0;i<9;i++) if(b.x[i]!=(unsigned char)(s*37+i*5)) return 44;
    }
    return 0;
}
#endif
