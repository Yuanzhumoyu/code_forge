//! 后端及其目标前缀的原子注册表。
//!
//! 两类索引由同一把锁保护：目标查询成功后，一定能找到对应后端。
//! 注册先取得独占的待发布凭据；调用者可以在持有凭据时提交已校验的 ABI
//! 数据，然后一次发布后端和前缀。失败或丢弃凭据不会改变任何索引。

use crate::ErasedCompiler;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock, RwLock, RwLockWriteGuard};

#[derive(Default)]
struct Catalog {
    backends: BTreeMap<String, Arc<dyn ErasedCompiler>>,
    targets: BTreeMap<String, String>,
}

/// 后端注册表；全局实例与隔离实例具有相同的发布语义。
#[derive(Default)]
pub struct Registry {
    catalog: RwLock<Catalog>,
}

/// 持有注册表写锁的待发布后端。
///
/// 构造时已验证名称、全部前缀及冲突。持有期间不能递归查询此注册表，
/// 也不能调用插件代码；该阶段只允许提交已准备好的宿主数据。
/// 丢弃表示取消，只有 [`Self::publish`] 会改变注册表。
#[must_use = "只有 publish 会发布后端；丢弃凭据会取消注册"]
pub struct BackendRegistration<'a> {
    catalog: RwLockWriteGuard<'a, Catalog>,
    name: String,
    backend: Arc<dyn ErasedCompiler>,
    targets: Vec<String>,
}

impl BackendRegistration<'_> {
    /// 提交已验证的注册项；提交阶段不执行插件回调或可失败校验。
    pub fn publish(mut self) {
        self.catalog
            .backends
            .insert(self.name.clone(), self.backend);
        for target in self.targets {
            self.catalog.targets.insert(target, self.name.clone());
        }
    }
}

impl Registry {
    /// 创建隔离注册表，便于宿主控制后端与动态库的释放时机。
    pub fn new() -> Self {
        Self::default()
    }

    /// 获取进程级注册表；其中的后端拥有者通常存活到进程结束。
    pub fn global() -> &'static Self {
        static INSTANCE: OnceLock<Registry> = OnceLock::new();
        INSTANCE.get_or_init(Self::new)
    }

    /// 校验并保留一次注册位置，不发布任何状态。
    ///
    /// 后端名不允许覆盖。不同后端的前缀不能互相包含，否则相同目标会
    /// 因加载顺序选择不同的实现。一个后端内的重复前缀同样视为声明错误。
    pub fn prepare_backend(
        &self,
        backend: Arc<dyn ErasedCompiler>,
        targets: &[String],
    ) -> Result<BackendRegistration<'_>, String> {
        // 身份方法可能由宿主扩展实现，必须在取得锁之前调用。
        let name = backend.name().to_string();
        if name.is_empty() || name.trim() != name || name.chars().any(char::is_control) {
            return Err("后端名必须是非空且不含首尾空白或控制字符的字符串".into());
        }
        let isa = backend.isa();
        if isa.is_empty() || isa.trim() != isa || isa.chars().any(char::is_control) {
            return Err("后端 ISA 必须是非空且不含首尾空白或控制字符的字符串".into());
        }
        let mut sorted = targets.to_vec();
        sorted.sort();
        for (i, target) in sorted.iter().enumerate() {
            if target.is_empty()
                || !target
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
            {
                return Err(format!("后端 `{name}` 的目标前缀 `{target}` 无效"));
            }
            if i > 0 && sorted[i - 1] == *target {
                return Err(format!("后端 `{name}` 重复声明目标前缀 `{target}`"));
            }
        }
        let catalog = self.catalog.write().map_err(|_| "后端注册表锁已投毒")?;
        if catalog.backends.contains_key(&name) {
            return Err(format!("后端 `{name}` 已注册，禁止覆盖"));
        }
        for target in &sorted {
            for (existing, isa) in &catalog.targets {
                if target.starts_with(existing) || existing.starts_with(target) {
                    return Err(format!(
                        "后端 `{name}` 前缀 `{target}` 与 `{isa}` 的 `{existing}` 冲突"
                    ));
                }
            }
        }
        Ok(BackendRegistration {
            catalog,
            name,
            backend,
            targets: sorted,
        })
    }

    /// 校验并原子发布后端与全部目标前缀；失败保持原状态。
    pub fn register_backend(
        &self,
        backend: Arc<dyn ErasedCompiler>,
        targets: &[String],
    ) -> Result<(), String> {
        self.prepare_backend(backend, targets)?.publish();
        Ok(())
    }

    /// 按名称取得共享后端所有权；注册表销毁不会使已取得的后端失效。
    pub fn lookup(&self, name: &str) -> Option<Arc<dyn ErasedCompiler>> {
        self.catalog
            .read()
            .expect("后端注册表锁已投毒")
            .backends
            .get(name)
            .cloned()
    }

    /// 后端是否已发布。
    pub fn contains(&self, name: &str) -> bool {
        self.catalog
            .read()
            .expect("后端注册表锁已投毒")
            .backends
            .contains_key(name)
    }

    /// 一次查询取得实际编译器所有权；后端名不充当 ISA 名，也不要求二次查表。
    /// 释放目录后仍可使用返回实例，其 ISA、ABI 和编译能力沿同一实例取得。
    pub fn backend_for_target(&self, triple: &str) -> Option<Arc<dyn ErasedCompiler>> {
        let catalog = self.catalog.read().expect("后端注册表锁已投毒");
        catalog
            .targets
            .iter()
            .find(|(prefix, _)| triple.starts_with(prefix.as_str()))
            .and_then(|(_, name)| catalog.backends.get(name))
            .cloned()
    }

    /// 已发布的 `(后端注册名, 前缀)`，按前缀稳定排序；ISA 由后端实例提供。
    pub fn target_entries(&self) -> Vec<(String, String)> {
        self.catalog
            .read()
            .expect("后端注册表锁已投毒")
            .targets
            .iter()
            .map(|(prefix, isa)| (isa.clone(), prefix.clone()))
            .collect()
    }
}

#[cfg(test)]
mod tests;
