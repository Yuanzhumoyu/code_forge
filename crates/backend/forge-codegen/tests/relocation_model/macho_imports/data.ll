@LOCAL_WORD = global i64 1393629662747950352, align 8
@FOREIGN_WORD = external global i64

define aapcs64 ptr @local_address() {
entry:
    ret ptr @LOCAL_WORD
}
define aapcs64 ptr @external_address() {
entry:
    ret ptr @FOREIGN_WORD
}
define aapcs64 i64 @read_external() {
entry:
    %v = load i64, ptr @FOREIGN_WORD
    ret i64 %v
}
define aapcs64 void @write_local(i64 %v) {
entry:
    store i64 %v, ptr @LOCAL_WORD
    ret void
}
