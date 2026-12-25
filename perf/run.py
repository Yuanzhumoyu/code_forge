"""性能对比运行编排：身份、Forge Criterion 基线、stdlib 双后端、报告。

这不是 workspace 成员；重依赖（Cranelift）在 `perf/harness` 的独立 workspace 里。
本脚本只负责编排与 JSON 汇总，失败模式与仓库验证脚本一致：缺工具/缺数据必须显式
`unavailable`，不能静默写 0。
"""

import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import subprocess
import sys

import families
import tool_identity
import validate

ROOT = Path(__file__).resolve().parent.parent
CRITERION = ROOT / "target" / "criterion"
DEFAULT_GROUPS = ("comparison", "code_size", "codegen", "optimizations", "end_to_end", "throughput")


def run_id():
    stamp = datetime.now(timezone.utc).strftime("%Y%m%dT%H%M%SZ")
    sha = tool_identity.git_state()["sha"] or "nogit"
    return f"{stamp}-{sha[:12]}"


def toolchain_versions(identity):
    tools = identity["tools"]
    rustc = tools["rustc"]
    fields = rustc.get("fields", {}) if rustc.get("status") == "ok" else {}
    return {
        "rustc": rustc.get("version") or "unavailable",
        "rustc_llvm": fields.get("LLVM version"),
        "clang": tools["clang"].get("version") if tools["clang"].get("status") == "ok" else None,
        "gcc": tools["gcc"].get("version") if tools["gcc"].get("status") == "ok" else None,
        "gnu_as": tools["gnu_as"].get("version") if tools["gnu_as"].get("status") == "ok" else None,
        "cranelift": tools["cranelift"].get("version")
        if tools["cranelift"].get("status") in {"ok", "declared"}
        else None,
        "llvm_objdump": tools["llvm_objdump"].get("version")
        if tools["llvm_objdump"].get("status") == "ok"
        else None,
        "ld_lld": tools["ld_lld"].get("version")
        if tools["ld_lld"].get("status") == "ok"
        else None,
        "python": identity["machine"]["python"],
    }


def base_document(samples, warmup=5, notes=None):
    identity = tool_identity.collect()
    git = identity["git"]
    machine = identity["machine"]
    return {
        "schema_version": 1,
        "run": {
            "id": run_id(),
            "utc": datetime.now(timezone.utc).isoformat(),
            "git_sha": git["sha"],
            "dirty": git["dirty"],
            "host": f"{machine['os']}-{machine['arch']}-{machine['cpu']}".strip("-"),
            "os": machine["os"],
            "arch": machine["arch"],
            "cpu": machine["cpu"],
            "memory_bytes": machine["memory_bytes"],
            "cargo_lock_sha256": git["cargo_lock_sha256"],
            "rustc_identity_sha256": git["rustc_identity_sha256"],
        },
        "toolchain": toolchain_versions(identity),
        "method": {
            "warmup": warmup,
            "samples": samples,
            "statistic": "median",
            "comparison_statistic": "paired median of ratios",
            "noise_floor_pct": 5,
            "interleaved": True,
            "notes": notes or "",
        },
        "cases": [],
        "comparisons": [],
        "unavailable": [],
    }


def unavailable_tools(identity):
    result = []
    for name, tool in identity["tools"].items():
        if tool.get("status") == "unavailable":
            result.append({"tool": name, "reason": tool.get("reason", "unavailable")})
    return result


def write_document(document, out, baseline=None):
    validate.validate_run(document)
    if baseline is not None and Path(baseline).exists():
        # 基线 append-only(perf/baselines/README):已存在的文件不覆盖,新运行写新文件。
        raise RuntimeError(f"基线已存在,拒绝覆盖(append-only):{baseline}")
    out = Path(out)
    out.parent.mkdir(parents=True, exist_ok=True)
    text = json.dumps(document, ensure_ascii=False, indent=2) + "\n"
    out.write_text(text, encoding="utf-8")
    print(out)
    if baseline is not None:
        baseline = Path(baseline)
        baseline.parent.mkdir(parents=True, exist_ok=True)
        baseline.write_text(text, encoding="utf-8")
        print(baseline)


def criterion_benchmark():
    return CRITERION


def collect_criterion(prefixes=DEFAULT_GROUPS):
    """读取 Criterion `new/estimates.json`，返回 (cases, missing_reason)。

    Criterion 可能在同一个 id 下保留历史；只读 `new/`，不读 `base/`。估算值单位 ns。
    """
    if not CRITERION.is_dir():
        return [], f"没有 Criterion 报告目录 {CRITERION}（先运行 cargo bench）"
    estimates = sorted(CRITERION.rglob("new/estimates.json"))
    if not estimates:
        return [], f"{CRITERION} 下没有 new/estimates.json（基准没有实际运行？）"
    cases = []
    for estimate in estimates:
        try:
            relative = estimate.relative_to(CRITERION).parts[:-2]
        except ValueError:
            continue
        if not relative:
            continue
        case_id = "/".join(relative)
        n = 0
        benchmark = estimate.parent / "benchmark.json"
        if benchmark.is_file():
            try:
                meta = json.loads(benchmark.read_text(encoding="utf-8"))
                # directory_name 把 `/` 换成 `_`；full_id 才是稳定的基准路径与组名。
                case_id = meta.get("full_id") or case_id
            except (OSError, TypeError, ValueError):
                pass
        sample = estimate.parent / "sample.json"
        if sample.is_file():
            try:
                n = len(json.loads(sample.read_text(encoding="utf-8")).get("times", []))
            except (OSError, TypeError, ValueError):
                n = 0
        if prefixes and case_id.split("/", 1)[0] not in prefixes:
            continue
        try:
            data = json.loads(estimate.read_text(encoding="utf-8"))
            median = float(data["median"]["point_estimate"]) / 1000.0
        except (OSError, KeyError, TypeError, ValueError) as error:
            return [], f"{estimate}: 无法解析 Criterion 估算值：{error}"
        cases.append(
            {
                "family": "forge",
                "case": case_id,
                "opt": "criterion",
                "status": "ok",
                "metrics": {"compile_us": {"median": median, "n": n}},
            }
        )
    if not cases:
        return [], f"没有匹配组 {prefixes} 的 Criterion 结果"
    return cases, None


def run_criterion(measurement_time, filter_expression):
    env = os.environ.copy()
    env.setdefault("CARGO_HOME", str(ROOT / "target" / "cargo-home"))
    env.setdefault("TEMP", str(ROOT / "target" / "tmp"))
    env.setdefault("TMP", str(ROOT / "target" / "tmp"))
    env["CARGO_INCREMENTAL"] = "0"
    command = [
        "cargo",
        "bench",
        "--bench",
        "compile_bench",
        "--",
        filter_expression,
        "--measurement-time",
        str(measurement_time),
        "--noplot",
    ]
    print("RUN", " ".join(command), flush=True)
    result = subprocess.run(command, cwd=ROOT, env=env, check=False)
    if result.returncode != 0:
        raise RuntimeError(f"cargo bench 退出 {result.returncode}")


def cmd_identity(_args):
    print(json.dumps(tool_identity.collect(), ensure_ascii=False, indent=2))
    return 0


def cmd_validate(args):
    paths = [Path(item) for item in args.files]
    if not paths:
        baselines = ROOT / "perf" / "baselines"
        paths = sorted(baselines.rglob("*.json")) if baselines.is_dir() else []
    if not paths:
        print("没有待校验的基线（perf/baselines 下暂无 JSON）；校验器契约由 perf-contract 覆盖")
        return 0
    failed = False
    for path in paths:
        try:
            validate.validate_file(path)
            print(f"{path}: ok")
        except validate.SchemaError as error:
            failed = True
            print(f"{path}: {error}", file=sys.stderr)
    return 1 if failed else 0


def cmd_smoke(args):
    groups = tuple(args.groups)
    run_criterion(args.measurement_time, args.filter)
    cases, reason = collect_criterion(groups)
    document = base_document(samples=1, warmup=0, notes="Criterion estimates; compile_us 已由 ns 换算")
    document["cases"] = cases
    document["unavailable"] = unavailable_tools(tool_identity.collect())
    if reason:
        document["unavailable"].append({"tool": "criterion", "reason": reason})
    out = Path(args.out) if args.out else ROOT / "target" / "perf" / f"smoke-{document['run']['id']}.json"
    write_document(document, out, args.baseline)
    return 0 if cases else 1


def cmd_collect(args):
    """从已有 Criterion 报告生成 run JSON（不重跑基准）。"""
    cases, reason = collect_criterion(tuple(args.groups))
    document = base_document(samples=1, warmup=0, notes="collected from existing Criterion output")
    document["cases"] = cases
    document["unavailable"] = unavailable_tools(tool_identity.collect())
    if reason:
        document["unavailable"].append({"tool": "criterion", "reason": reason})
    out = Path(args.out) if args.out else ROOT / "target" / "perf" / f"collected-{document['run']['id']}.json"
    write_document(document, out, args.baseline)
    return 0 if cases else 1


def _stdlib_cases(levels, backend=None, output=None):
    """运行 verification/stdlib.py 双后端构建,返回 (cases, 错误串 | None)。

    这是 methodology §1 第 1 行(Forge vs rustc/LLVM)的整程序口径;
    cmd_stdlib 与 cmd_full 共用。
    """
    output = Path(output) if output else ROOT / "target" / "perf" / "stdlib"
    command = [
        sys.executable,
        "-B",
        "verification/stdlib.py",
        "--levels",
        *[str(level) for level in levels],
        "--metrics",
        "--output",
        str(output),
    ]
    if backend:
        command.extend(["--backend", str(backend)])
    print("RUN", " ".join(command), flush=True)
    result = subprocess.run(command, cwd=ROOT, check=False)
    if result.returncode != 0:
        return [], f"stdlib.py 退出 {result.returncode}"
    runs = sorted(output.glob("run-*/result.json"))
    if not runs:
        return [], f"{output} 下没有 result.json"
    result_json = json.loads(runs[-1].read_text(encoding="utf-8"))
    cases = []
    for executable in result_json.get("executables", []):
        metrics = executable.get("metrics") or {}
        seconds = metrics.get("buildSeconds")
        cases.append(
            {
                "family": executable.get("implementation", "forge"),
                "case": executable.get("case", "stdlib"),
                "opt": "O" + str(executable.get("level", "?")),
                "status": "ok" if "error" not in metrics else "error",
                "reason": metrics.get("error") or "",
                "metrics": {
                    "compile_us": {"median": seconds * 1_000_000, "n": 1}
                    if isinstance(seconds, (int, float))
                    else None,
                    "artifact_bytes": metrics.get("artifact_bytes"),
                    "text_bytes": metrics.get("text_bytes"),
                    "instructions": metrics.get("instructions"),
                    "branches": metrics.get("branches"),
                    "spills": (metrics.get("events") or {}).get("spills"),
                    "edits": (metrics.get("events") or {}).get("edits"),
                    "peak_live": (metrics.get("events") or {}).get("peak_live"),
                },
                "artifact": executable.get("path"),
                "stdout_sha256": (executable.get("streams") or {}).get("stdout", {}).get("sha256"),
            }
        )
    return cases, None


def cmd_stdlib(args):
    cases, error = _stdlib_cases(args.levels, args.backend, args.output)
    if error:
        raise RuntimeError(error)
    document = base_document(samples=1, warmup=0, notes="stdlib.py dual-backend builds; compile seconds only")
    document["cases"] = cases
    document["unavailable"] = unavailable_tools(tool_identity.collect())
    out = Path(args.out) if args.out else ROOT / "target" / "perf" / f"stdlib-{document['run']['id']}.json"
    write_document(document, out, args.baseline)
    return 0


def cmd_kernels(args):
    document = base_document(
        samples=args.runtime_samples,
        warmup=args.runtime_warmup,
        notes=(
            "S3 kernels: 编译为 rustc/gcc 进程墙钟"
            f"(warmup {args.compile_warmup}/samples {args.compile_samples},forge/llvm 交错);"
            "runtime 为内核自计时 time_ns(排除进程启动噪声);"
            "checksum 跨实现逐位一致后记 stdout_sha256"
        ),
    )
    identity = tool_identity.collect()
    document["unavailable"].extend(unavailable_tools(identity))
    ok = families.run_kernels(
        document,
        tuple(args.families),
        identity,
        kernels=tuple(args.kernels),
        opt_levels=tuple(args.opt_levels),
        compile_warmup=args.compile_warmup,
        compile_samples=args.compile_samples,
        runtime_warmup=args.runtime_warmup,
        runtime_samples=args.runtime_samples,
    )
    out = Path(args.out) if args.out else ROOT / "target" / "perf" / f"kernels-{document['run']['id']}.json"
    write_document(document, out, args.baseline)
    return 0 if ok else 1


def cmd_full(args):
    document = base_document(
        samples=1,
        warmup=0,
        notes="full run: Forge Criterion + stdlib 双后端 + S3 kernels;未接线 family 显式 unavailable",
    )
    identity = tool_identity.collect()
    document["unavailable"].extend(unavailable_tools(identity))
    # release 后端由整程序对比与内核对比共用;没请求 forge 时保持 None。
    backend = backend_error = None
    if "forge" in args.families:
        if args.reuse_criterion:
            # 前一步（如 `gate --subset perf` 的 smoke）刚跑过同一组基准：只汇总，不重跑。
            print("REUSE 已有 Criterion 报告（不重跑）", flush=True)
        else:
            run_criterion(args.measurement_time, args.filter)
        cases, reason = collect_criterion(tuple(args.groups))
        document["cases"].extend(cases)
        if reason:
            document["unavailable"].append({"tool": "criterion", "reason": reason})
        # 整程序对比与内核对比共用同一份 release 后端:debug 后端会单方面抬高
        # Forge 的构建秒数,对 LLVM 不公平。
        backend, backend_error = (
            families.ensure_backend(families.base_env())
            if identity["tools"]["rustc"]["status"] == "ok"
            else (None, "rustc 不可用,未构建 forge 后端")
        )
        if backend is not None:
            try:
                stdlib_cases, error = _stdlib_cases(args.levels, backend)
            except (OSError, ValueError, KeyError, RuntimeError) as failure:
                stdlib_cases, error = [], f"stdlib.py 异常中断:{failure}"
            if error:
                document["unavailable"].append({"tool": "stdlib", "reason": error})
            else:
                document["cases"].extend(stdlib_cases)
        # 后端构建失败时 stdlib 与 forge 内核都缺席;原因由 run_kernels 记
        # forge-backend,不把它误标成 stdlib 自己的问题。
    kernel_families = [f for f in ("forge", "llvm", "gcc", "cranelift") if f in args.families]
    if kernel_families:
        try:
            families.run_kernels(
                document,
                tuple(kernel_families),
                identity,
                compile_warmup=args.compile_warmup,
                compile_samples=args.compile_samples,
                backend=backend,
                backend_error=backend_error,
            )
        except (OSError, ValueError, KeyError, RuntimeError, subprocess.SubprocessError) as failure:
            # 某个环节异常中断不能丢掉其它家族已采到的数据:记原因,保留已有 cases。
            document["unavailable"].append({"tool": "kernels", "reason": f"内核对比中断:{failure}"})
    if "asm" in args.families:
        document["unavailable"].append(
            {"tool": "asm", "reason": "family 尚未接线：见 comparison-methodology §1 第 4 行"}
        )
    out = Path(args.out) if args.out else ROOT / "target" / "perf" / f"full-{document['run']['id']}.json"
    write_document(document, out, args.baseline)
    return 0


def cmd_render(args):
    import render

    render.main(["--input", *map(str, args.files), "--out", str(args.out)])
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)

    identity = sub.add_parser("identity", help="打印工具/机器身份 JSON")
    identity.set_defaults(func=cmd_identity)

    validate_cmd = sub.add_parser("validate", help="校验 run-v1 JSON（默认 perf/baselines 全部）")
    validate_cmd.add_argument("files", nargs="*")
    validate_cmd.set_defaults(func=cmd_validate)

    smoke = sub.add_parser("smoke", help="运行 Forge Criterion 子集并写出机读结果")
    smoke.add_argument("--measurement-time", type=int, default=1)
    smoke.add_argument("--filter", default="comparison|code_size")
    smoke.add_argument("--groups", nargs="+", default=list(DEFAULT_GROUPS))
    smoke.add_argument("--out", type=Path)
    smoke.add_argument("--baseline", type=Path, help="另写入 perf/baselines 的追加式基线")
    smoke.set_defaults(func=cmd_smoke)

    collect = sub.add_parser("collect", help="从已有 Criterion 报告生成 run JSON（不重跑）")
    collect.add_argument("--groups", nargs="+", default=list(DEFAULT_GROUPS))
    collect.add_argument("--out", type=Path)
    collect.add_argument("--baseline", type=Path)
    collect.set_defaults(func=cmd_collect)

    stdlib = sub.add_parser("stdlib", help="运行 stdlib 双后端并汇总 metrics")
    stdlib.add_argument("--levels", nargs="+", default=["0", "2"])
    stdlib.add_argument("--backend", type=Path)
    stdlib.add_argument("--output", type=Path, default=ROOT / "target" / "perf" / "stdlib")
    stdlib.add_argument("--out", type=Path)
    stdlib.add_argument("--baseline", type=Path)
    stdlib.set_defaults(func=cmd_stdlib)

    full = sub.add_parser("full", help="组合运行（未接线的 family 显式 unavailable）")
    full.add_argument("--families", nargs="+", default=["forge", "llvm", "cranelift", "gcc", "asm"])
    full.add_argument("--measurement-time", type=int, default=3)
    full.add_argument("--filter", default="comparison|code_size")
    full.add_argument("--groups", nargs="+", default=list(DEFAULT_GROUPS))
    full.add_argument("--levels", nargs="+", default=["0", "2"])
    full.add_argument("--compile-warmup", type=int, default=1)
    full.add_argument("--compile-samples", type=int, default=9)
    full.add_argument(
        "--reuse-criterion",
        action="store_true",
        help="不重跑 Criterion，汇总已有报告（前一步 smoke 刚跑过时使用）",
    )
    full.add_argument("--out", type=Path)
    full.add_argument("--baseline", type=Path)
    full.set_defaults(func=cmd_full)

    kernels = sub.add_parser("kernels", help="S3 内核对比：forge/llvm/gcc/cranelift 编译与运行计时")
    kernels.add_argument("--families", nargs="+", default=["forge", "llvm", "gcc", "cranelift"],
                         choices=["forge", "llvm", "gcc", "cranelift"])
    kernels.add_argument("--kernels", nargs="+", default=list(families.KERNELS),
                         choices=list(families.KERNELS))
    kernels.add_argument("--opt-levels", nargs="+", default=["O0", "O2"],
                         choices=list(families.OPT_LEVELS))
    kernels.add_argument("--compile-warmup", type=int, default=1)
    kernels.add_argument("--compile-samples", type=int, default=9)
    kernels.add_argument("--runtime-warmup", type=int, default=families.RUNTIME_WARMUP)
    kernels.add_argument("--runtime-samples", type=int, default=families.RUNTIME_SAMPLES)
    kernels.add_argument("--out", type=Path)
    kernels.add_argument("--baseline", type=Path, help="另写入 perf/baselines 的追加式基线")
    kernels.set_defaults(func=cmd_kernels)

    render = sub.add_parser("render", help="把 run JSON 渲染成 Markdown")
    render.add_argument("files", nargs="+", type=Path)
    render.add_argument("--out", type=Path, default=ROOT / "docs" / "performance" / "COMPARISONS.md")
    render.set_defaults(func=cmd_render)

    arguments = parser.parse_args(argv)
    try:
        return arguments.func(arguments)
    except (RuntimeError, OSError, validate.SchemaError) as error:
        print(error, file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
