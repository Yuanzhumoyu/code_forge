//! 宽值改写后的活值检查，与拆肢算法分离。
use super::*;

/// 泄漏守卫：任何**活着的**整数 `bits > W` ⇒ 明确失败（不静默回退成宽 GPR）。
///
/// **只扫活值**（非墓碑指令结果/操作数 + 块参数）：就地墓碑化保留结果和值类型，
/// `inst_order` 与 `dfg.values()` 都会含已死值，不能仅凭类型判断。
pub(super) fn guard_no_wide_left(
    func: &Function,
    types_ctx: &forge_ir::ir::types::TypeContext,
    w: u32,
) -> Result<(), IrError> {
    let store = types_ctx.borrow();
    // 用法表：**没有使用者的宽值不算泄漏**——ABI 边界改写会把原来的形参值摘掉
    // （换成指针 + load），旧值仍留在块参数表里但已没人用。判"还在参与"才是有意义的判据。
    let check = |v: Value| -> Result<(), IrError> {
        // 没有使用者的宽值不算泄漏（返回值也走 use_lists ⇒ 真被用着就一定有使用者）。
        if !func.use_lists.has_uses(v) {
            return Ok(());
        }
        let Some(t) = func.dfg.value_type(v) else {
            return Ok(());
        };
        if matches!(t, TypeId::VOID) {
            return Ok(());
        }
        if is_wide_int(&store, t, w) {
            // **诊断价值**：说清"剩下的是谁"。只报"泄漏"会让下一个人从头猜（本轮实测踩到）。
            return Err(wide_shape_unsupported(&format!(
                "宽值未完全 split（泄漏守卫）：值 {v:?} 类型 {t:?}（{} 位）",
                store.size_bytes(t) * 8
            )));
        }
        Ok(())
    };
    for (block, bd) in func.dfg.blocks() {
        // 终结符与 inst_order 分开存放；分支条件、switch 判别值和传参边同样是活使用。
        if let Some(term) = func.dfg.block_terminator(block) {
            for &value in &func.dfg.inst_data(term).operands {
                check(value)?;
            }
        }
        for &pv in bd.param_values.iter() {
            check(pv)?;
        }
        for &ii in bd.inst_order.iter() {
            let d = func.dfg.inst_data(ii);
            if d.is_tombstone() {
                continue;
            }
            for &r in d.results.iter() {
                check(r)?;
            }
            for &o in d.operands.iter() {
                check(o)?;
            }
        }
    }
    Ok(())
}
