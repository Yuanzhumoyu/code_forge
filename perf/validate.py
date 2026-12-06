"""`perf/schema/run-v1.schema.json` 的无依赖校验器。

仓库的 Python 验证环境不保证安装 `jsonschema`；这里按 schema 的**必填字段与类型**
做显式校验（schema 文件仍是人读契约）。新增字段时两边一起改。
"""

import json
from pathlib import Path

STATUSES = {"ok", "unavailable", "error"}
FAMILIES = {"forge", "llvm", "cranelift", "gcc", "asm"}


class SchemaError(ValueError):
    pass


def _require(condition, message):
    if not condition:
        raise SchemaError(message)


def _string(value, path, allow_empty=False):
    _require(isinstance(value, str), f"{path} 必须是字符串")
    _require(allow_empty or bool(value), f"{path} 不能为空")


def _integer(value, path, minimum=None, nullable=False):
    if nullable and value is None:
        return
    _require(isinstance(value, int) and not isinstance(value, bool), f"{path} 必须是整数")
    if minimum is not None:
        _require(value >= minimum, f"{path} 不能小于 {minimum}")


def _number(value, path, nullable=False):
    if nullable and value is None:
        return
    _require(
        isinstance(value, (int, float)) and not isinstance(value, bool),
        f"{path} 必须是数字",
    )


def _distribution(value, path):
    _require(isinstance(value, dict), f"{path} 必须是对象")
    _require(set(value) <= {"median", "p10", "p90", "n"}, f"{path} 有未知字段：{set(value)}")
    _require("median" in value and "n" in value, f"{path} 缺少 median/n")
    _number(value["median"], path + ".median")
    _integer(value["n"], path + ".n", minimum=0)
    for key in ("p10", "p90"):
        if key in value:
            _number(value[key], path + "." + key, nullable=True)


def validate_run(document, source="<run>"):
    _require(isinstance(document, dict), f"{source} 必须是对象")
    _require(document.get("schema_version") == 1, f"{source}.schema_version 必须是 1")
    for key in ("run", "toolchain", "method", "cases", "comparisons", "unavailable"):
        _require(key in document, f"{source} 缺少 {key}")

    run = document["run"]
    _require(isinstance(run, dict), f"{source}.run 必须是对象")
    for key in ("id", "utc", "host", "os", "arch"):
        _string(run.get(key), f"{source}.run.{key}")
    _string(run.get("cpu"), f"{source}.run.cpu", allow_empty=True)
    _require(isinstance(run.get("dirty"), bool), f"{source}.run.dirty 必须是布尔")
    _require("git_sha" in run, f"{source}.run 缺少 git_sha")
    if run["git_sha"] is not None:
        _string(run["git_sha"], f"{source}.run.git_sha")
    if "memory_bytes" in run:
        _integer(run["memory_bytes"], f"{source}.run.memory_bytes", minimum=1, nullable=True)
    for key in ("cargo_lock_sha256", "rustc_identity_sha256"):
        if key in run and run[key] is not None:
            _string(run[key], f"{source}.run.{key}")

    toolchain = document["toolchain"]
    _require(isinstance(toolchain, dict), f"{source}.toolchain 必须是对象")
    _string(toolchain.get("rustc"), f"{source}.toolchain.rustc")
    _string(toolchain.get("python"), f"{source}.toolchain.python")
    for key, value in toolchain.items():
        if value is not None:
            _string(value, f"{source}.toolchain.{key}", allow_empty=True)

    method = document["method"]
    _require(isinstance(method, dict), f"{source}.method 必须是对象")
    _integer(method.get("warmup"), f"{source}.method.warmup", minimum=0)
    _integer(method.get("samples"), f"{source}.method.samples", minimum=1)
    _string(method.get("statistic"), f"{source}.method.statistic")
    _string(
        method.get("comparison_statistic", "paired median of ratios"),
        f"{source}.method.comparison_statistic",
    )
    if "noise_floor_pct" in method:
        _number(method["noise_floor_pct"], f"{source}.method.noise_floor_pct", nullable=True)
    if "interleaved" in method:
        _require(isinstance(method["interleaved"], bool), f"{source}.method.interleaved 必须是布尔")
    if "notes" in method:
        _string(method["notes"], f"{source}.method.notes", allow_empty=True)

    _require(isinstance(document["cases"], list), f"{source}.cases 必须是数组")
    for index, case in enumerate(document["cases"]):
        path = f"{source}.cases[{index}]"
        _require(isinstance(case, dict), f"{path} 必须是对象")
        _require(case.get("family") in FAMILIES, f"{path}.family 非法：{case.get('family')!r}")
        _string(case.get("case"), path + ".case")
        _string(case.get("opt"), path + ".opt")
        _require(case.get("status") in STATUSES, f"{path}.status 非法")
        if case["status"] != "ok":
            _string(case.get("reason"), path + ".reason")
        if "reason" in case:
            _string(case["reason"], path + ".reason", allow_empty=True)
        metrics = case.get("metrics")
        _require(isinstance(metrics, dict), f"{path}.metrics 必须是对象")
        for key in ("artifact_bytes", "text_bytes", "instructions", "branches", "spills",
                    "edits", "peak_live"):
            if key in metrics:
                _integer(metrics[key], f"{path}.metrics.{key}", minimum=0, nullable=True)
        for key in ("compile_us", "runtime_ns_per_iter"):
            if key in metrics and metrics[key] is not None:
                _distribution(metrics[key], f"{path}.metrics.{key}")
        for key in ("artifact", "stdout_sha256"):
            if key in case and case[key] is not None:
                _string(case[key], f"{path}.{key}", allow_empty=True)

    _require(isinstance(document["comparisons"], list), f"{source}.comparisons 必须是数组")
    for index, comparison in enumerate(document["comparisons"]):
        path = f"{source}.comparisons[{index}]"
        _require(isinstance(comparison, dict), f"{path} 必须是对象")
        for key in ("a", "b", "metric"):
            _string(comparison.get(key), f"{path}.{key}")
        _number(comparison.get("ratio"), f"{path}.ratio")
        _require(comparison["ratio"] >= 0, f"{path}.ratio 不能为负")
        _integer(comparison.get("n"), f"{path}.n", minimum=0)
        if "ci95" in comparison:
            ci = comparison["ci95"]
            _require(isinstance(ci, list) and len(ci) == 2, f"{path}.ci95 必须是两个数")
            for item in ci:
                _number(item, f"{path}.ci95[]")
        if "verdict" in comparison:
            _string(comparison["verdict"], f"{path}.verdict", allow_empty=True)

    _require(isinstance(document["unavailable"], list), f"{source}.unavailable 必须是数组")
    for index, item in enumerate(document["unavailable"]):
        path = f"{source}.unavailable[{index}]"
        _require(isinstance(item, dict), f"{path} 必须是对象")
        _string(item.get("tool"), f"{path}.tool")
        _string(item.get("reason"), f"{path}.reason")
    return document


def validate_file(path):
    path = Path(path)
    try:
        document = json.loads(path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise SchemaError(f"{path}: 读取或解析失败：{error}") from error
    return validate_run(document, str(path))
