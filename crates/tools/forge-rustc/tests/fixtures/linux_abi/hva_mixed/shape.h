/* 与 Rust 端独立声明源布局；同一组签名用于 Clang 自身对照与选择实际函数指针。
 */
typedef unsigned int U4 __attribute__((vector_size(16)));
typedef float F4 __attribute__((vector_size(16)));
typedef unsigned int U2 __attribute__((vector_size(8)));
typedef unsigned short S4 __attribute__((vector_size(8)));
typedef struct {
  U4 a, b;
} Pair;
typedef struct {
  U4 a;
  F4 b;
} DifferentLanes;
typedef struct {
  struct {
    U2 a[2];
  } x;
  S4 b[2];
} NestedFour;
#define SHAPES(X) X(pair, Pair) X(lanes, DifferentLanes) X(nested, NestedFour)
/* 裸机尚未设置普通可非对齐访问的页属性。依据所有被测类型取最大对齐，
 * 防止独立 C 的整向量 memcpy 在字节观察区触发对齐异常。 */
#define MEMBER(k, T) T k;
typedef union {
  SHAPES(MEMBER)
} Hvas;
#undef MEMBER
alignas(Hvas) extern unsigned char seen[sizeof(Pair)], reply[sizeof(Pair)];
extern unsigned int selected;
#define DECL(k, T)                                                             \
  static_assert(sizeof(T) == sizeof(Pair));                                    \
  T recv_##k(T);                                                               \
  T alt_##k(T);                                                                \
  void direct_##k(const T *, T *);                                             \
  void pointer_##k(const T *, T *, T (*)(T));
SHAPES(DECL)
