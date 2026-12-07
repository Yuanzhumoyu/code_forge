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

    /// 任意具名子阶段的稳态汇总（最近 1000 次样本的中位数）。
    pub(crate) fn summarize_stages(
        label: &str,
        function: &str,
        stages: &[(&'static str, Duration)],
    ) {
        thread_local! {
            static STATS: std::cell::RefCell<
                std::collections::BTreeMap<String, Vec<Vec<u128>>>,
            > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
        }
        let key = format!("{label}|{function}");
        STATS.with(|cell| {
            let mut stats = cell.borrow_mut();
            let samples = stats.entry(key).or_default();
            samples.push(stages.iter().map(|(_, d)| d.as_nanos()).collect());
            if samples.len() < 1000 {
                return;
            }
            let parts = stages
                .iter()
                .enumerate()
                .map(|(i, (name, _))| {
                    let mut column: Vec<u128> = samples.iter().map(|s| s[i]).collect();
                    column.sort_unstable();
                    format!("{name}={:.1}", column[column.len() / 2] as f64 / 1000.0)
                })
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!("[codegen-{label} {function}] n=1000 {parts}");
            samples.clear();
        });
    }

    /// `FORGE_TRACE_TIMING` 的**低开销稳态汇总**：按函数名在线程内收集最近
    /// 1000 次样本，打印中位数与均值。逐次 `eprintln` 会把写盘时间混进后续编译与
    /// 基准（实测 trace 的 total 可被抬到 3×）；中位数用于剔除一次性初始化/抢占
    /// 极值（曾观察到 min=0.1µs、mean≈20µs 的长尾分布）。
    pub(crate) fn summarize_if_due(&self, function: &str) {
        type Sample = [u128; 8]; // total + 7 stages
        thread_local! {
            static STATS: std::cell::RefCell<
                std::collections::BTreeMap<String, (u64, Vec<Sample>)>,
            > = const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
        }
        const STAGES: [&str; 7] = [
            "blocks", "vreg", "lower", "peep", "regalloc", "frame", "emit",
        ];
        STATS.with(|cell| {
            let mut stats = cell.borrow_mut();
            let entry = stats
                .entry(function.to_string())
                .or_insert_with(|| (0, Vec::with_capacity(1000)));
            let mut sample = [0u128; 8];
            sample[0] = self.total().as_nanos();
            for (i, name) in STAGES.iter().enumerate() {
                sample[i + 1] = self.get(name).as_nanos();
            }
            entry.0 += 1;
            entry.1.push(sample);
            if entry.1.len() < 1000 {
                return;
            }
            let n = entry.1.len() as f64;
            let mut medians = [0u128; 8];
            for (i, median) in medians.iter_mut().enumerate() {
                let mut column: Vec<u128> = entry.1.iter().map(|s| s[i]).collect();
                column.sort_unstable();
                *median = column[column.len() / 2];
            }
            let mean = |i: usize| entry.1.iter().map(|s| s[i]).sum::<u128>() as f64 / n;
            let stages = STAGES
                .iter()
                .enumerate()
                .map(|(i, name)| format!("{name}={:.1}", medians[i + 1] as f64 / 1000.0))
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!(
                "[codegen-summary {function}] n=1000 total_med={:.1}us total_avg={:.1}us {stages}",
                medians[0] as f64 / 1000.0,
                mean(0) / 1000.0,
            );
            entry.1.clear();
        });
    }
}
