/* 调用者和被调者来自不同对象。上下半部都用非零、互异的值，连续调用不共享期望结果。 */
typedef float V __attribute__((ext_vector_type(4)));
typedef unsigned long long U;
_Static_assert(sizeof(V) == 16 && _Alignof(V) == 16, "vector layout");
int _fltused = 0;
#ifdef FORGE_SEND
extern void forge(const V *, V *, U, U);
V native(U head, V v, U tail) {
    if (head != 11 || tail != 29) return (V){0,0,0,0};
    return (V){v[3],v[2],v[1],v[0]};
}
#else
extern V forge(U, V, U);
#endif
int entry(void) {
    for (unsigned n = 0; n < 2; ++n) {
        V v = n ? (V){-12, 31, 54, -7} : (V){41, -9, 27, 60};
#ifdef FORGE_SEND
        V r = {0,0,0,0};
        forge(&v, &r, 11, 29);
        for (unsigned i = 0; i < 4; ++i) if (r[i] != v[3-i]) return 11+i;
#else
        V r = forge(11, v, 29);
        for (unsigned i = 0; i < 4; ++i) if (r[i] != v[i]) return 21+i;
#endif
    }
    return 0;
}
