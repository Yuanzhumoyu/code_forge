# 基线（append-only）

按 `<host>/<YYYY-MM-DD>-<git-sha>.json` 存放 `run-v1` 基线。**不覆盖旧文件**：
新运行写新文件，报告脚本负责把多次运行并列展示。

- 只存中位数/比值与工具身份，不存原始样本或产物。
- 棘轮按 `run.host` 分组：一台机器的基线只与它自己的历史比较，跨机不比。
  `--min-runs N` 让不足 N 份的机器处于观察期（违规只报告，不判红）。
- 工具身份取 `run.toolchain`（forge/llvm 看 `rustc`，gcc 看 `gcc`，cranelift 看
  `cranelift`）：与最新基线不同的旧基线不参与该用例的比较（`version_mismatch`）。
- nightly（`.github/workflows/perf-nightly.yml`）把 `linux-x86_64/` 的基线追加提交
  回仓库；手写 `--baseline` 时目标文件已存在会被拒绝，不覆盖。
- `python -B perf/run.py validate` 校验本目录全部 JSON。
