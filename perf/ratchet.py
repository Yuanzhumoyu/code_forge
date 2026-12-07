#!/usr/bin/env python3
"""run-v1 基线的棘轮检查（S4）。

只比较**同一机器/同一 schema** 的连续基线：取最新一次运行，与它之前 N 次的
中位数比较；阈值来自 comparison-methodology.md。

用法：
    python -B perf/ratchet.py                      # 自动扫描 perf/baselines/**
    python -B perf/ratchet.py --previous 3 --time-pct 8
    python -B perf/ratchet.py --files a.json b.json ... --json

退出码：0 = 无违规 / 1 = 有违规 / 2 = 输入不足（少于 2 次运行）。
"""

from __future__ import annotations

import argparse
import json
import statistics
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_GLOB = "perf/baselines/**/*.json"

# 确定性指标阈值 (相对回退, 绝对增量)
DETERMINISTIC = {
    "text_bytes": (0.005, 0),
    "instructions": (0.005, 0),
    "spills": (0.01, 1),
    "edits": (0.01, 1),
    "peak_live": (0.05, 0),
}


def load_runs(paths: list[Path]) -> list[dict]:
    runs = []
    for path in sorted(paths):
        try:
            doc = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError) as error:
            print(f"skip {path}: {error}", file=sys.stderr)
            continue
        if doc.get("schema_version") != 1:
            print(f"skip {path}: schema_version != 1", file=sys.stderr)
            continue
        doc.setdefault("_path", str(path))
        runs.append(doc)
    runs.sort(key=lambda r: r.get("run", {}).get("utc", ""))
    return runs


def case_key(case: dict) -> tuple:
    return (
        case.get("family", ""),
        case.get("case", ""),
        case.get("opt", ""),
    )


def median(values: list[float]) -> float:
    return float(statistics.median(values))


def check(runs: list[dict], previous: int, time_pct: float) -> tuple[list[str], int]:
    if len(runs) < 2:
        return [], len(runs)
    latest = runs[-1]
    history = runs[-(previous + 1) : -1]

    latest_cases = {
        case_key(c): c
        for c in latest.get("cases", [])
        if c.get("status", "ok") == "ok"
    }
    history_cases: dict[tuple, list[dict]] = {}
    for run in history:
        for case in run.get("cases", []):
            if case.get("status", "ok") == "ok":
                history_cases.setdefault(case_key(case), []).append(case)

    violations: list[str] = []
    for key, case in sorted(latest_cases.items()):
        old = history_cases.get(key, [])
        if not old:
            continue
        labels = "/".join(part for part in key if part)
        for metric, (rel, absolute) in DETERMINISTIC.items():
            if metric not in case.get("metrics", {}):
                continue
            new_values = [
                c["metrics"][metric]
                for c in [case]
                if isinstance(c["metrics"].get(metric), (int, float))
            ]
            old_values = [
                c["metrics"][metric]
                for c in old
                if isinstance(c["metrics"].get(metric), (int, float))
            ]
            if not new_values or not old_values:
                continue
            new = float(new_values[0])
            base = median(old_values)
            if new > base + absolute and new > base * (1.0 + rel):
                violations.append(
                    f"{labels}: {metric} {base:.4g} -> {new:.4g} "
                    f"(+{100 * (new - base) / max(base, 1e-9):.2f}%)"
                )
        new_time = case.get("metrics", {}).get("compile_us", {}).get("median")
        old_times = [
            c.get("metrics", {}).get("compile_us", {}).get("median")
            for c in old
        ]
        old_times = [float(t) for t in old_times if isinstance(t, (int, float))]
        if isinstance(new_time, (int, float)) and old_times:
            base = median(old_times)
            if new_time > base * (1.0 + time_pct / 100.0):
                violations.append(
                    f"{labels}: compile_us {base:.1f} -> {new_time:.1f} "
                    f"(+{100 * (new_time - base) / base:.2f}%)"
                )
    return violations, len(runs)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--previous", type=int, default=3, help="比较前 N 次运行")
    parser.add_argument("--time-pct", type=float, default=8.0, help="时间回退阈值 %%")
    parser.add_argument("--files", nargs="+", type=Path, help="显式基线文件列表")
    parser.add_argument("--json", action="store_true", help="输出机读结果")
    args = parser.parse_args(argv)

    paths = args.files or sorted(ROOT.glob(DEFAULT_GLOB))
    runs = load_runs(paths)
    violations, count = check(runs, args.previous, args.time_pct)
    if args.json:
        print(
            json.dumps(
                {"runs": count, "violations": violations}, ensure_ascii=False, indent=2
            )
        )
    else:
        print(f"runs={count} previous={args.previous} time_pct={args.time_pct}")
        for line in violations:
            print("REGRESSION", line)
        if not violations:
            print("no regression")
    if count < 2:
        print("insufficient baselines (need >= 2)", file=sys.stderr)
        return 2
    return 1 if violations else 0


if __name__ == "__main__":
    raise SystemExit(main())
