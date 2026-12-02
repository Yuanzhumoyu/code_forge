//! 帧模板先解析成有类型的绑定，再共同用于候选检查与发射。
//! 字符串中的编号只标记动态参数，语义由指令槽决定；漏写操作数不能补零。
use super::*;
use crate::dsl::{codegen::register_encoding, register_alloc};

enum Binding {
    Value,
    Base,
    Offset,
    Memory,
    Literal(i64),
}

pub(super) struct Transfer<'a> {
    info: &'a InstInfo<'a>,
    bindings: Vec<Binding>,
    value: usize,
    base: (RegClass, u32),
    address: Option<(usize, usize)>,
    carrier: RegClass,
}

fn named(model: &IsaModel, name: &str) -> Result<(RegClass, u32), String> {
    let reg = register_alloc::named(model, name)?;
    if reg.0 != model.addr_class()? {
        return Err(format!("spill base {name} must use the address class"));
    }
    Ok(reg)
}

fn reg_expr((class, index): (RegClass, u32)) -> TokenStream {
    quote! { Reg::from_index(#index, #class) }
}

impl<'a> Transfer<'a> {
    pub(super) fn parse(
        infos: &'a [InstInfo<'a>],
        model: &IsaModel,
        template: &SpillTemplate,
        load: bool,
        base_override: Option<&str>,
    ) -> Result<Self, String> {
        let text = if load {
            &template.load
        } else {
            &template.store
        };
        let (name, args) = text
            .trim()
            .split_once(char::is_whitespace)
            .unwrap_or((text.trim(), ""));
        let info = inst_info_by_name(infos, name)
            .ok_or_else(|| format!("spill template references unknown instruction {name}"))?;
        let args: Vec<_> = args.split(',').map(str::trim).collect();
        if args.len() != info.operands.len() {
            return Err(format!(
                "spill template {name}: operand count must match instruction"
            ));
        }
        let default = template
            .base
            .as_deref()
            .or_else(|| model.machine_frame().and_then(|f| f.fp.as_deref()))
            .ok_or("spill template has no frame base")?;
        let base = named(model, base_override.unwrap_or(default))?;
        // 坐标名描述真实基址，不能让 base=SP 却消费 FP 距离。仅比较后端声明
        // 解析出的身份，不按寄存器拼写、编码号或架构名推断。
        let coordinate_base = match template.offset_base.as_deref() {
            None | Some("fp") => model.machine_frame().and_then(|f| f.fp.as_deref()),
            Some("sp") => model.machine_frame().map(|f| f.sp.as_str()),
            Some(other) => {
                return Err(format!(
                    "spill template {name}: unknown offset_base {other}"
                ));
            }
        }
        .ok_or_else(|| format!("spill template {name}: coordinate base is not declared"))?;
        if named(model, default)? != named(model, coordinate_base)? {
            return Err(format!(
                "spill template {name}: base differs from offset_base coordinate"
            ));
        }
        let mut value = None;
        let mut address_base = None;
        let mut offset = None;
        let mut memory = None;
        let mut bindings = Vec::new();
        for (index, (arg, (_, _, slot, role))) in args.iter().zip(&info.operands).enumerate() {
            let numbered = arg
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
            let binding = match (numbered, slot.kind) {
                (true, OperandKind::Reg) => {
                    if value.replace(index).is_some()
                        || *role
                            != if load {
                                OperandRole::Out
                            } else {
                                OperandRole::In
                            }
                    {
                        return Err(format!(
                            "spill template {name}: needs one value operand with matching direction"
                        ));
                    }
                    Binding::Value
                }
                (true, OperandKind::Mem) => {
                    if memory.replace(index).is_some() {
                        return Err(format!("spill template {name}: needs one memory operand"));
                    }
                    Binding::Memory
                }
                (true, OperandKind::Imm | OperandKind::Label) => {
                    if offset.replace(index).is_some() {
                        return Err(format!("spill template {name}: needs one displacement"));
                    }
                    Binding::Offset
                }
                (false, OperandKind::Reg) => {
                    // 先验证原模板，再应用 SP 上下文；不能用替换掩盖拼错的基址。
                    let literal = named(model, arg)?;
                    if literal != named(model, default)? {
                        return Err(format!(
                            "spill template {name}: literal base differs from declared base"
                        ));
                    }
                    if address_base.replace(index).is_some() || *role != OperandRole::In {
                        return Err(format!("spill template {name}: needs one input base"));
                    }
                    Binding::Base
                }
                (false, OperandKind::Imm | OperandKind::Label) => {
                    let n = super::super::integration::parse_i64_lit(arg)
                        .map_err(|_| format!("spill template {name}: invalid immediate {arg}"))?;
                    if slot
                        .imm_range()
                        .is_some_and(|(lo, hi)| !(lo..=hi).contains(&n))
                        || n % slot.unit() != 0
                    {
                        return Err(format!(
                            "spill template {name}: literal immediate outside operand range"
                        ));
                    }
                    Binding::Literal(n)
                }
                _ => return Err(format!("spill template {name}: unsupported operand {arg}")),
            };
            bindings.push(binding);
        }
        let address = match (memory, address_base, offset) {
            (Some(_), None, None) => None,
            (None, Some(base), Some(off)) => Some((base, off)),
            _ => {
                return Err(format!(
                    "spill template {name}: needs a memory operand or paired base/displacement"
                ));
            }
        };
        Ok(Self {
            info,
            bindings,
            value: value.ok_or_else(|| format!("spill template {name}: missing value operand"))?,
            base,
            address,
            carrier: template.class,
        })
    }

    fn value_class(&self) -> RegClass {
        self.info.operands[self.value]
            .2
            .class
            .unwrap_or(self.carrier)
    }

    fn address_plan(
        &self,
        infos: &[InstInfo],
        model: &IsaModel,
    ) -> Result<Option<super::super::frame_address::Access>, String> {
        self.address
            .map(|(base, off)| {
                super::super::frame_address::access(
                    model,
                    infos,
                    self.info.operands[base].2,
                    self.info.operands[off].2,
                    self.base,
                )
            })
            .transpose()
    }

    pub(super) fn accepts(
        &self,
        infos: &[InstInfo],
        model: &IsaModel,
    ) -> Result<TokenStream, String> {
        if self
            .address_plan(infos, model)?
            .is_some_and(|a| !a.direct && !a.materialize)
        {
            return Ok(quote! { false });
        }
        let class = self.value_class();
        let accepted =
            register_encoding::accepts_expr(self.info.operands[self.value].2, quote! { encoded });
        Ok(quote! {
            topology.view_as(reg, #class).is_some_and(|view| {
                <Reg as TryFrom<RegRef>>::try_from(RegRef::new(view.class, view.num)).ok()
                    .is_some_and(|encoded| #accepted)
            })
        })
    }

    /// 先估算所需指令数，再编码最佳候选。不能为了比较两个基址，先展开
    /// 一个很远的地址的全部加法；距离计算使用无符号绝对值以覆盖 i64::MIN。
    pub(super) fn cost(&self, infos: &[InstInfo], model: &IsaModel) -> Result<TokenStream, String> {
        let Some((_, off)) = self.address else {
            return Ok(quote! { Some(1u64) });
        };
        let slot = self.info.operands[off].2;
        let (lo, hi) = slot.imm_range().ok_or("frame displacement missing range")?;
        let unit = slot.unit();
        let access = self.address_plan(infos, model)?.expect("explicit address");
        let direct = access.direct;
        let fallback = if access.materialize {
            let (add_lo, add_hi) = super::super::frame_address::arithmetic_range(model, infos)?;
            let negative = add_lo.unsigned_abs();
            let positive = add_hi as u64;
            quote! { Some(1 + __off.unsigned_abs().div_ceil(if __off < 0 { #negative } else { #positive }).max(1)) }
        } else {
            quote! { None }
        };
        Ok(quote! {
            if #direct && (#lo..=#hi).contains(&__off) && __off % #unit == 0 { Some(1u64) }
            else { #fallback }
        })
    }

    pub(super) fn emit(&self, infos: &[InstInfo], model: &IsaModel) -> Result<TokenStream, String> {
        let class = self.value_class();
        let base = reg_expr(self.base);
        let address = match self.address {
            Some((_, off)) => super::super::frame_address::prepare(
                model,
                infos,
                self.info.operands[off].2,
                &base,
                &quote! { __off },
                self.address_plan(infos, model)?.expect("explicit address"),
            )?,
            None => quote! {},
        };
        let fields = self.bindings.iter().zip(&self.info.operands).map(
            |(binding, (_, fid, _, _))| {
                let value = match binding {
                    Binding::Value => {
                        quote! { Reg::from_index(__frame_encoding(__preg, #class)?, #class) }
                    }
                    Binding::Base => quote! { __frame_base },
                    Binding::Offset => quote! { __frame_off },
                    Binding::Memory => {
                        quote! { MemRef { base: Some(#base), disp: __off, index: None, scale: 1 } }
                    }
                    Binding::Literal(n) => quote! { #n },
                };
                quote! { #fid: #value }
            },
        );
        let vn = &self.info.vn;
        Ok(quote! {
            // 整次搬运编码成功后才发布；非法值或偏移不能留下已执行的地址前缀。
            let mut __frame_prefix = Vec::<u8>::new();
            #address
            let __bytes = __encode_for_sink(&Inst::#vn { #(#fields),* }, __sink).map_err(crate::IrError::Emit)?;
            __frame_prefix.extend_from_slice(&__bytes);
            Ok(__frame_prefix)
        })
    }

    /// 探测前只能使用直接 SP 访存；不能为保存入口值先破坏地址 scratch。
    /// 仅接受单一访存副作用、无隐式写，编码视图的实际 write 区间也须一致。
    pub(super) fn probe(
        &self,
        infos: &[InstInfo],
        model: &IsaModel,
        load: bool,
    ) -> Result<Option<(TokenStream, TokenStream)>, String> {
        if self
            .info
            .inst
            .implicit_regs
            .as_ref()
            .is_some_and(|r| !r.is_empty())
            || self
                .info
                .inst
                .effect
                .iter()
                .any(|e| *e != if load { Effect::Read } else { Effect::Write })
        {
            return Ok(None);
        }
        let direct = match self.address_plan(infos, model)? {
            Some(a) if !a.direct => return Ok(None),
            Some(_) => {
                let slot = self.info.operands[self.address.unwrap().1].2;
                let (lo, hi) = slot.imm_range().ok_or("probe displacement needs a range")?;
                let unit = slot.unit();
                quote! { (#lo..=#hi).contains(&__off) && __off % #unit == 0 }
            }
            None => quote! { true },
        };
        let class = self.value_class();
        let accepted =
            register_encoding::accepts_expr(self.info.operands[self.value].2, quote! { encoded });
        let emit = self.emit(infos, model)?;
        let accepts = quote! {
            topology.view_as(__preg, #class).is_some_and(|view| {
                topology.require(view) == topology.require(__preg)
                    && <Reg as TryFrom<RegRef>>::try_from(RegRef::new(view.class, view.num)).ok()
                        .is_some_and(|encoded| #accepted)
            })
        };
        Ok(Some((
            accepts.clone(),
            quote! {
                if #direct && #accepts { #emit } else { Err(crate::IrError::Emit("probe transfer requires a direct SP address".into())) }
            },
        )))
    }
}
