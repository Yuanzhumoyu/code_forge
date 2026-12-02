//! 唯一的 rustc 代码生成环境入口；解析后的配置不再保留环境读取器。
use code_forge::backend::CompileOptions;
use rustc_session::config::OptLevel;
use std::collections::HashMap;
use std::ffi::OsString;

pub(crate) struct Configuration {
    pub options: CompileOptions,
    pub traces: crate::trace::TraceSnapshot,
    pub threads: usize,
    pub single_object: bool,
}

impl Configuration {
    pub(crate) fn from_env(level: OptLevel) -> Result<Self, String> {
        // vars_os 在入口取得整份 OS 环境，不因不同解析器重复查询而捕获不同的值。
        // 只保留本入口的命名空间；插件发现仍有自己的入口，不把它变成编译任务查询。
        let values = std::env::vars_os()
            .filter_map(|(key, value)| {
                let key = key.to_str()?;
                // Windows 的环境名称不区分 ASCII 大小写；保留 OS 查找语义。
                let key = if cfg!(windows) {
                    key.to_ascii_uppercase()
                } else {
                    key.to_owned()
                };
                (key.starts_with("FORGE_") || key == "DBG_CODE").then_some((key, value))
            })
            .collect::<HashMap<_, _>>();
        Self::parse(level, &values)
    }

    fn parse(level: OptLevel, values: &HashMap<String, OsString>) -> Result<Self, String> {
        let value = |name: &str| -> Result<Option<String>, String> {
            values
                .get(name)
                .map(|text| {
                    text.to_str()
                        .map(str::to_owned)
                        .ok_or_else(|| format!("{name} 必须是 UTF-8 文本"))
                })
                .transpose()
        };
        let options = super::optimization::parse(
            level,
            values.get("FORGE_OPT_LEVEL").map(OsString::as_os_str),
        )?
        .with_optimizer(super::optimizer_options(value)?)
        .with_diagnostics(super::diagnostics::parse(value)?);
        for name in values
            .keys()
            .filter(|name| name.starts_with("FORGE_TRACE_"))
        {
            if !code_forge::forge_isa_runtime::diagnostics::KNOBS
                .iter()
                .any(|knob| knob.name == name)
            {
                return Err(format!(
                    "未登记的追踪开关 {name}；名称见 docs/reference/backend-pipeline.md"
                ));
            }
        }
        let traces = crate::trace::TraceSnapshot::parse(value)?;
        let single_object = match value("FORGE_SINGLE_OBJECT")?.as_deref() {
            None | Some("0") => false,
            Some("1") => true,
            _ => return Err("FORGE_SINGLE_OBJECT 只接受 0/1".into()),
        };
        let threads = match value("FORGE_CODEGEN_THREADS")? {
            None => 0,
            Some(text) if !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit()) => {
                text.parse()
                    .map_err(|_| "FORGE_CODEGEN_THREADS 超出本机 usize 范围".to_owned())?
            }
            _ => return Err("FORGE_CODEGEN_THREADS 只接受非负十进制整数".into()),
        };
        Ok(Self {
            options,
            traces,
            threads,
            single_object,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(pairs: &[(&str, &str)]) -> Configuration {
        Configuration::parse(
            OptLevel::More,
            &pairs
                .iter()
                .map(|(key, value)| ((*key).to_owned(), OsString::from(*value)))
                .collect(),
        )
        .unwrap()
    }

    #[test]
    fn one_snapshot_serves_optimizer_codegen_and_frontend_traces() {
        let on = config(&[
            ("FORGE_TRACE_IR", "1"),
            ("FORGE_TRACE_MIR", "1"),
            ("FORGE_SINGLE_OBJECT", "1"),
            ("FORGE_CODEGEN_THREADS", "4"),
        ]);
        let off = config(&[("FORGE_TRACE_IR", "0"), ("FORGE_TRACE_MIR", "0")]);
        assert!(crate::trace::trace_enabled("IR", &on.traces));
        assert!(crate::trace::trace_enabled("MIR", &on.traces));
        assert!(
            on.options
                .diagnostics()
                .trace(code_forge::backend::Trace::Ir, "probe")
        );
        assert!(!crate::trace::trace_enabled("IR", &off.traces));
        assert!(!crate::trace::trace_enabled("MIR", &off.traces));
        assert!(
            !off.options
                .diagnostics()
                .trace(code_forge::backend::Trace::Ir, "probe")
        );
        assert!(on.single_object && on.threads == 4);
        assert!(!off.single_object && off.threads == 0);
        assert!(crate::trace::trace_enabled("MIR", &on.traces));
    }

    #[test]
    fn scheduling_and_every_registered_trace_reject_invalid_text() {
        for name in code_forge::forge_isa_runtime::diagnostics::KNOBS
            .iter()
            .map(|knob| knob.name)
            .chain(["FORGE_SINGLE_OBJECT", "FORGE_CODEGEN_THREADS"])
        {
            for text in ["", "yes", "-1", " 1", "1 "] {
                let values = HashMap::from([(name.to_owned(), OsString::from(text))]);
                let error = Configuration::parse(OptLevel::More, &values).err().unwrap();
                assert!(error.contains(name), "{name}: {error}");
            }
        }
        let values = HashMap::from([(
            "FORGE_CODEGEN_THREADS".into(),
            OsString::from(format!("{}0", usize::MAX)),
        )]);
        assert!(
            Configuration::parse(OptLevel::More, &values)
                .err()
                .unwrap()
                .contains("FORGE_CODEGEN_THREADS")
        );
        for text in ["0", "1", "8"] {
            assert_eq!(
                config(&[("FORGE_CODEGEN_THREADS", text)]).threads,
                text.parse::<usize>().unwrap()
            );
        }
    }
}
