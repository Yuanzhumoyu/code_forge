//! 契约传输复用实际目标与原始计划；类型和属性不能由有损 JitType 投影重建。
use super::*;
use crate::plugin_abi::codec::{Reader, Writer};

impl FunctionContract {
    pub(crate) fn encode_source(
        &self,
        w: &mut Writer,
        target: &TargetSpec,
        plan: &AbiPlan,
    ) -> Result<(), String> {
        // 公共 JitSig 字段可被调用方修改；不能编码时悄悄择一。
        if !self.agrees_with(target, plan) {
            return Err("signature and exact contract disagree".into());
        }
        let Self {
            params,
            returns,
            variadic,
            ..
        } = self;
        w.u32(u32::from(*variadic));
        for values in [params, returns] {
            w.count(values.len())?;
            for value in values {
                value.encode(w)?;
            }
        }
        Ok(())
    }
    pub(crate) fn decode_source(
        r: &mut Reader<'_>,
        target: Arc<TargetSpec>,
        plan: AbiPlan,
    ) -> Result<Self, String> {
        let variadic = r.boolean()?;
        let mut values = || {
            let count = r.count(40)?;
            r.allocate::<ValueContract>(count)?;
            (0..count)
                .map(|_| ValueContract::decode(r))
                .collect::<Result<Vec<_>, _>>()
        };
        let params = values()?;
        let returns = values()?;
        if variadic != plan.variadic {
            return Err("contract variadic flag mismatch".into());
        }
        Ok(Self {
            target,
            params,
            returns,
            variadic,
            plan,
        })
    }
}
impl ValueContract {
    fn encode(&self, w: &mut Writer) -> Result<(), String> {
        let Self { ty, attrs } = self;
        ty.encode(w, 0)?;
        let Attributes {
            byval,
            sret,
            zeroext,
            signext,
            inreg,
            consecutive,
            align,
            extra,
        } = attrs;
        for ty in [byval, sret] {
            w.u32(u32::from(ty.is_some()));
            if let Some(ty) = ty {
                ty.encode(w, 0)?;
            }
        }
        for flag in [zeroext, signext, inreg, consecutive] {
            w.u32(u32::from(*flag));
        }
        w.u32(*align);
        w.count(extra.len())?;
        for name in extra {
            w.text(name)?;
        }
        Ok(())
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, String> {
        let ty = TypeContract::decode(r, 0)?;
        let byval = if r.boolean()? {
            Some(TypeContract::decode(r, 0)?)
        } else {
            None
        };
        let sret = if r.boolean()? {
            Some(TypeContract::decode(r, 0)?)
        } else {
            None
        };
        let zeroext = r.boolean()?;
        let signext = r.boolean()?;
        let inreg = r.boolean()?;
        let consecutive = r.boolean()?;
        let align = r.u32()?;
        if (align != 0 && !align.is_power_of_two()) || (zeroext && signext) {
            return Err("invalid ABI attributes".into());
        }
        let count = r.count(4)?;
        r.allocate::<forge_ir::ImmStr>(count)?;
        let mut extra: Vec<forge_ir::ImmStr> = Vec::with_capacity(count);
        for _ in 0..count {
            let name = r.text()?;
            if extra
                .last()
                .is_some_and(|previous| previous.as_str() >= name.as_str())
            {
                return Err("contract attributes must be sorted and unique".into());
            }
            extra.push(name.into());
        }
        Ok(Self {
            ty,
            attrs: Attributes {
                byval,
                sret,
                zeroext,
                signext,
                inreg,
                consecutive,
                align,
                extra,
            },
        })
    }
}
