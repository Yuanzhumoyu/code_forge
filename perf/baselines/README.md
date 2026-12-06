# 基线（append-only）

按 `<host>/<YYYY-MM-DD>-<git-sha>.json` 存放 `run-v1` 基线。**不覆盖旧文件**：
新运行写新文件，报告脚本负责把多次运行并列展示。

- 只存中位数/比值与工具身份，不存原始样本或产物。
- 工具版本与旧基线不同时，报告标 `version_mismatch`，棘轮排除该行。
- `python -B perf/run.py validate` 校验本目录全部 JSON。
