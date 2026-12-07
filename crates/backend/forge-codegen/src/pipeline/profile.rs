//! 单函数编译的命名计时（v30 M2）。
//!
//! 取代 `compile_stages` 里 `_t1.._t7` 的一串裸 `Instant`：标记名就是
//! `COMPILE-DONE` 事件的字段名，事件拼装与 `FORGE_TRACE_TIMING` 都从这里取。
//! 标记缺失 ⇒ 0（不会悄悄改变事件字段集合——字段表由守卫钉住）。

use std::time::{Duration, Instant};

/// 一次单函数编译的计时器。
pub(crate) struct Profile {
    start: Instant,
    last: Instant,
    marks: Vec<(&'static str, Duration)>,
}

impl Profile {
    /// 开始计时（在 `COMPILE-START` 之前调用）。
    pub(crate) fn start() -> Self {
        let now = Instant::now();
        Self {
            start: now,
            last: now,
            marks: Vec::new(),
        }
    }

    /// 记录"自上次 `mark` 以来"的耗时。
    pub(crate) fn mark(&mut self, name: &'static str) {
        let now = Instant::now();
        self.marks.push((name, now.duration_since(self.last)));
        self.last = now;
    }

    /// 从 `start` 到现在的总耗时。
    pub(crate) fn total(&self) -> Duration {
        self.start.elapsed()
    }

    /// 取某个标记的耗时；没有该标记 ⇒ 0。
    pub(crate) fn get(&self, name: &str) -> Duration {
        self.marks
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, d)| *d)
            .unwrap_or_default()
    }

    /// `FORGE_TRACE_TIMING` 的**低开销汇总**：按函数名在线程内累计，每 1000 次
    /// 打印一行平均值。逐次 `eprintln` 会把写盘时间混进后续编译与基准（实测 trace
    /// 的 total 可被抬到 3×），汇总口径只做一次线程内累加。
    pub(crate) fn summarize_if_due(&self, function: &str) {
        thread_local! {
            static STATS: std::cell::RefCell<
                std::collections::BTreeMap<String, (u64, u128, [u128; 7])>,
            > = std::cell::RefCell::new(std::collections::BTreeMap::new());
        }
        const STAGES: [&str; 7] = [
            "blocks", "vreg", "lower", "peep", "regalloc", "frame", "emit",
        ];
        STATS.with(|cell| {
            let mut stats = cell.borrow_mut();
            let entry = stats
                .entry(function.to_string())
                .or_insert((0, 0, [0u128; 7]));
            entry.0 += 1;
            entry.1 += self.total().as_nanos();
            for (slot, name) in entry.2.iter_mut().zip(STAGES) {
                *slot += self.get(name).as_nanos();
            }
            if entry.0 % 1000 == 0 {
                let n = entry.0 as f64;
                let stages = STAGES
                    .iter()
                    .enumerate()
                    .map(|(i, name)| format!("{name}={:.1}", entry.2[i] as f64 / n / 1000.0))
                    .collect::<Vec<_>>()
                    .join(" ");
                eprintln!(
                    "[codegen-summary {function}] n={} total_avg={:.1}us {stages}",
                    entry.0,
                    entry.1 as f64 / n / 1000.0
                );
            }
        });
    }
}
