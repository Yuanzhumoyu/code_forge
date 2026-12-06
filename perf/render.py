"""把 `perf/schema/run-v1.schema.json` 的运行结果渲染成 `docs/performance/COMPARISONS.md`。

只渲染机读数据，不在渲染器里补结论；任何缺失都显示 `-` 或 `unavailable`。
"""

import argparse
import json
from pathlib import Path
import textwrap

ROOT = Path(__file__).resolve().parent.parent


def cell(value):
    if value is None:
        return "-"
    if isinstance(value, float):
        if value >= 1000:
            return f"{value:,.0f}"
        if value >= 10:
            return f"{value:.1f}"
        return f"{value:.2f}"
    return str(value)


def distribution(value):
    if not value:
        return "-"
    median = value.get("median")
    return cell(median)


def render(document):
    run = document["run"]
    toolchain = document["toolchain"]
    machine_line = textwrap.fill(
        f"- 机器：{run['host']}（{run['cpu']}；{run.get('memory_bytes') or '-'} bytes）",
        width=120,
        subsequent_indent="  ",
    )
    tools_line = textwrap.fill(
        f"- 工具：rustc `{toolchain.get('rustc')}`（LLVM {toolchain.get('rustc_llvm') or '-'}）、"
        f"clang `{toolchain.get('clang') or '-'}`、gcc `{toolchain.get('gcc') or '-'}`、"
        f"cranelift `{toolchain.get('cranelift') or '-'}`",
        width=120,
        subsequent_indent="  ",
    )
    lines = [
        f"## 运行 {run['id']}",
        "",
        f"- 采集：{run['utc']}",
        machine_line,
        f"- 提交：`{run.get('git_sha') or 'unknown'}`；dirty：{run['dirty']}",
        tools_line,
        "",
        "### 用例",
        "",
        "| family | case | opt | compile (µs) | runtime (ns) | artifact bytes | .text bytes | instrs | branches | spills | edits | peak live |",
        "| --- | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for case in document["cases"]:
        metrics = case.get("metrics") or {}
        lines.append(
            "| {family} | {case} | {opt} | {compile_us} | {runtime} | {artifact} | {text} | "
            "{instructions} | {branches} | {spills} | {edits} | {peak} |".format(
                family=case["family"],
                case=case["case"],
                opt=case["opt"],
                compile_us=distribution(metrics.get("compile_us")),
                runtime=distribution(metrics.get("runtime_ns_per_iter")),
                artifact=cell(metrics.get("artifact_bytes")),
                text=cell(metrics.get("text_bytes")),
                instructions=cell(metrics.get("instructions")),
                branches=cell(metrics.get("branches")),
                spills=cell(metrics.get("spills")),
                edits=cell(metrics.get("edits")),
                peak=cell(metrics.get("peak_live")),
            )
        )
    lines.extend(["", "### 对比", ""])
    if document["comparisons"]:
        lines.extend(
            [
                "| a | b | metric | ratio | 95% CI | n | verdict |",
                "| --- | --- | --- | ---: | --- | ---: | --- |",
            ]
        )
        for comparison in document["comparisons"]:
            ci = comparison.get("ci95")
            lines.append(
                "| {a} | {b} | {metric} | {ratio} | {ci} | {n} | {verdict} |".format(
                    a=comparison["a"],
                    b=comparison["b"],
                    metric=comparison["metric"],
                    ratio=cell(comparison.get("ratio")),
                    ci="–".join(cell(value) for value in ci) if ci else "-",
                    n=comparison.get("n", 0),
                    verdict=comparison.get("verdict") or "-",
                )
            )
    else:
        lines.append("（本次运行没有生成配对比值。）")
    lines.extend(["", "### 不可用工具/家族", ""])
    if document["unavailable"]:
        lines.extend(["| 工具/家族 | 原因 |", "| --- | --- |"])
        for item in document["unavailable"]:
            lines.append(f"| {item['tool']} | {item['reason']} |")
    else:
        lines.append("（无。）")
    lines.append("")
    return "\n".join(lines)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--input", nargs="+", type=Path, required=True)
    parser.add_argument("--out", type=Path, default=ROOT / "docs" / "performance" / "COMPARISONS.md")
    arguments = parser.parse_args(argv)
    documents = [json.loads(path.read_text(encoding="utf-8")) for path in arguments.input]
    text = (
        "# 编译器对比结果（生成）\n\n"
        "> 本文件由 `python -B perf/render.py` 从 run JSON 生成，**不要手改**。\n"
        "> 数据格式见 `perf/schema/run-v1.schema.json`；方法与噪声说明见\n"
        "> `docs/performance/comparison-methodology.md`。\n"
    )
    blocks = [render(document).rstrip() for document in documents]
    text += "\n" + "\n\n".join(blocks) + "\n"
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_text(text, encoding="utf-8")
    print(arguments.out)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
