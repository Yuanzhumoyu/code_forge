#!/usr/bin/env python3
"""run-v1 基线的棘轮检查（S4）。

只比较**同一机器/同一 schema** 的连续基线（按 `run.host` 分组）：每台机器取最新
一次运行，与它之前 N 次的中位数比较；阈值来自 comparison-methodology.md。工具身份
（`run.toolchain`）不同的历史基线不参与该用例的比较。

用法：
    python -B perf/ratchet.py                      # 自动扫描 perf/baselines/**
    python -B perf/ratchet.py --previous 3 --time-pct 8
    python -B perf/ratchet.py --files a.json b.json ... --json

退出码：0 = 无违规 / 1 = 有违规 / 2 = 输入不足（某台机器少于 2 次运行，不算红）。
某台机器的基线不足 `--min-runs` 份时处于观察期：违规只报告（PENDING），不计失败。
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

# 每个 family 的工具身份取自 `run.toolchain` 的哪个字段。工具版本不同的历史基线
# 不参与该用例的比较（baselines/README 的 `version_mismatch`）。Forge 后端自身的
# 源码变化正是棘轮要抓的，所以 forge 只看 rustc 前端版本。
FAMILY_TOOL = {
    "forge": "rustc",
    "llvm": "rustc",
    "gcc": "gcc",
    "cranelift": "cranelift",
    "asm": "gnu_as",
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


def host_key(run: dict) -> str:
    """基线所属机器；没有 host 的运行（旧文件、测试夹具）归入同一组。"""
    return str(run.get("run", {}).get("host", ""))


def version_mismatch(latest, old) -> bool:
    """两份基线都声明了工具身份且不同才算不匹配；任一方缺身份时不排除。"""
    return latest is not None and old is not None and latest != old


def check(
    runs: list[dict], previous: int, time_pct: float, min_runs: int = 2
) -> tuple[list[str], list[str], int]:
    """按机器分组比较；返回 (违规列表, 观察期违规列表, 基线不足以比较的机器数)。

    某台机器的基线达到 2 份才可比；不足 `min_runs` 份时其违规只报告、不判红
    （观察期：methodology §5 的"连续三次稳定 nightly 后启用"）。
    """
    if len(runs) < 2:
        return [], [], 1
    groups: dict[str, list[dict]] = {}
    for run in runs:
        groups.setdefault(host_key(run), []).append(run)
    violations: list[str] = []
    pending: list[str] = []
    insufficient = 0
    for host in sorted(groups):
        if len(groups[host]) < 2:
            insufficient += 1
            continue
        found = check_host(groups[host], previous, time_pct)
        prefix = f"[{host}] " if host else ""
        target = pending if len(groups[host]) < min_runs else violations
        target.extend(prefix + line for line in found)
    return violations, pending, insufficient


def check_host(runs: list[dict], previous: int, time_pct: float) -> list[str]:
    """同一台机器的连续基线（≥2 次）：最新一次 vs 之前 N 次的中位数。"""
    latest = runs[-1]
    history = runs[-(previous + 1) : -1]
    latest_toolchain = latest.get("toolchain") or {}

    latest_cases = {
        case_key(c): c
        for c in latest.get("cases", [])
        if c.get("status", "ok") == "ok"
    }
    history_cases: dict[tuple, list[tuple[dict, dict]]] = {}
    for run in history:
        toolchain = run.get("toolchain") or {}
        for case in run.get("cases", []):
            if case.get("status", "ok") == "ok":
                history_cases.setdefault(case_key(case), []).append((toolchain, case))

    violations: list[str] = []
    for key, case in sorted(latest_cases.items()):
        tool = FAMILY_TOOL.get(key[0])
        latest_version = latest_toolchain.get(tool) if tool else None
        # version_mismatch：工具身份不同的历史基线不参与该用例的比较。
        old = [
            old_case
            for old_toolchain, old_case in history_cases.get(key, [])
            if tool is None or not version_mismatch(latest_version, old_toolchain.get(tool))
        ]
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
    return violations


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--previous", type=int, default=3, help="比较前 N 次运行")
    parser.add_argument(
        "--min-runs",
        type=int,
        default=2,
        help="某台机器的基线少于此数时只报告违规、不判红（观察期）",
    )
    parser.add_argument("--time-pct", type=float, default=8.0, help="时间回退阈值 %%")
    parser.add_argument("--files", nargs="+", type=Path, help="显式基线文件列表")
    parser.add_argument("--json", action="store_true", help="输出机读结果")
    args = parser.parse_args(argv)

    paths = args.files or sorted(ROOT.glob(DEFAULT_GLOB))
    runs = load_runs(paths)
    violations, pending, insufficient = check(
        runs, args.previous, args.time_pct, args.min_runs
    )
    if args.json:
        print(
            json.dumps(
                {"runs": len(runs), "violations": violations, "pending": pending},
                ensure_ascii=False,
                indent=2,
            )
        )
    else:
        print(f"runs={len(runs)} previous={args.previous} time_pct={args.time_pct}")
        for line in violations:
            print("REGRESSION", line)
        for line in pending:
            print("PENDING", line)
        if not violations and not pending:
            print("no regression")
    # 退出码优先级：有违规 1 > 有机器基线不足 2 > 全部干净 0。
    if violations:
        return 1
    if insufficient:
        print(
            f"insufficient baselines (need >= 2) for {insufficient} host(s)",
            file=sys.stderr,
        )
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
