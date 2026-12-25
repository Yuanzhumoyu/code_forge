"""S3 家族运行器:forge/llvm/gcc/cranelift 的内核编译与运行计时。

对比口径(`docs/performance/comparison-methodology.md` §1/§3):

* "同输入":forge 与 llvm 用**同一份** `.rs` 内核(rustc 只换 codegen
  backend);gcc 用逐位等价的 `.c` 内核(§1 第 3 行"等价内核");cranelift
  走 `perf/harness` 的等价 IR 构建(后端级,不经 rustc 前端)。
* 计时:编译 = rustc/gcc 进程墙钟(warmup 后采样,forge/llvm 按**交错顺序**
  执行);运行 = 内核自计时 `time_ns`(stderr),排除进程启动噪声;stdout 的
  checksum 全程比对——同一内核的各实现输出必须逐位一致(Windows 文本模式
  换行归一化后)。
* 统计:配对中位数比值 + 95% bootstrap CI(固定种子,纯 Python 无三方依赖)。
* 缺工具/缺数据必须 `unavailable` + 原因,不写 0,不静默省略。
"""

import hashlib
import os
import random
import re
import statistics
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "verification"))

import artifact_metrics  # noqa: E402  (verification/ 下的产物度量:复用 llvm-objdump 口径)
import stdlib  # noqa: E402  (只复用 summarize_events,不触发其 main)
import tool_identity  # noqa: E402

KERNELS_DIR = ROOT / "perf" / "kernels"
KERNELS = ("simple_add", "many_ops", "loop")
OPT_LEVELS = {"O0": 0, "O2": 2}
RUNTIME_WARMUP = 5
RUNTIME_SAMPLES = 31
BOOTSTRAP_ROUNDS = 10_000
_BOOTSTRAP_SEED = 20261207

_BACKEND_DYLIB = ROOT / "target" / "release" / (
    "forge_rustc.dll"
    if os.name == "nt"
    else "libforge_rustc.dylib"
    if sys.platform == "darwin"
    else "libforge_rustc.so"
)
_HARNESS_EXE = ROOT / "perf" / "harness" / "target" / "release" / (
    "perf-harness.exe" if os.name == "nt" else "perf-harness"
)

#: 哨兵:调用方没有预先解析后端时,`run_kernels` 自己按需构建。
UNRESOLVED = object()


def base_env():
    """本仓库 cargo/rustc 子进程的统一环境:CARGO_HOME/TEMP 落在 target/ 内(不写用户目录)。"""
    env = os.environ.copy()
    env.setdefault("CARGO_HOME", str(ROOT / "target" / "cargo-home"))
    env.setdefault("TEMP", str(ROOT / "target" / "tmp"))
    env.setdefault("TMP", str(ROOT / "target" / "tmp"))
    env["CARGO_INCREMENTAL"] = "0"
    return env


def ensure_backend(env):
    """构建(或复用)release 的 forge-rustc dylib。

    S3 计时必须用 release 后端:stdlib.py 的 target/debug 是正确性验证口径,
    debug 后端会单方面抬高 forge 的编译耗时,对 LLVM 不公平。cargo 无变化时
    是 no-op,保证 dylib 与源码一致。
    """
    try:
        result = subprocess.run(
            ["cargo", "build", "-p", "forge-rustc", "--release"],
            cwd=ROOT, env=env, capture_output=True, text=True, timeout=3600, check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as failure:
        return None, f"cargo build -p forge-rustc --release 无法执行:{failure}"
    if result.returncode != 0:
        return None, f"cargo build -p forge-rustc --release 失败:{(result.stderr or '')[-2000:]}"
    if not _BACKEND_DYLIB.is_file() or not _BACKEND_DYLIB.stat().st_size:
        return None, f"构建成功但未找到后端动态库 {_BACKEND_DYLIB}"
    return _BACKEND_DYLIB, None


def _rustc_command(kernel, level, out, backend):
    command = [
        "rustc", "--edition", "2021",
        "-C", f"opt-level={level}",
        "-C", "panic=abort",
        "-C", "overflow-checks=off",
        str(KERNELS_DIR / f"{kernel}.rs"),
        "-o", str(out),
    ]
    if backend is not None:
        command.insert(1, f"-Zcodegen-backend={backend}")
    return command


def _gcc_command(gcc, kernel, level, out):
    return [gcc, f"-O{level}", str(KERNELS_DIR / f"{kernel}.c"), "-o", str(out)]


def _timed(command, env, timeout=120):
    start = time.perf_counter()
    proc = subprocess.run(
        command, cwd=ROOT, env=env, capture_output=True, timeout=timeout, check=False
    )
    return time.perf_counter() - start, proc


def _normalize_stdout(data):
    """Windows 文本模式把 C 的 `\\n` 翻成 `\\r\\n`,Rust 不翻;归一化后才能跨语言比对。"""
    return data.replace(b"\r\n", b"\n")


def _parse_time_ns(proc):
    match = re.search(rb"time_ns=(\d+)", proc.stderr or b"")
    return int(match.group(1)) if match else None


def _dist(values, scale=1.0):
    if not values:
        return None
    ordered = sorted(values)
    n = len(ordered)
    def quantile(q):
        index = min(n - 1, max(0, round(q * (n - 1))))
        return ordered[index] * scale
    return {
        "median": statistics.median(ordered) * scale,
        "p10": quantile(0.10),
        "p90": quantile(0.90),
        "n": n,
    }


def _paired_ratio(a_values, b_values):
    """逐对 a/b 比值的中位数 + 95% bootstrap CI(成对采样,非独立两样本)。"""
    # zip 严格配对:跳过任一侧的无效样本时不错位(比值必须来自同一轮)。
    ratios = [
        a / b
        for a, b in zip(a_values, b_values)
        if a is not None and b is not None and b > 0
    ]
    if not ratios:
        return None
    rng = random.Random(_BOOTSTRAP_SEED)
    boots = sorted(
        statistics.median(rng.choice(ratios) for _ in ratios)
        for _ in range(BOOTSTRAP_ROUNDS)
    )
    lo = boots[int(0.025 * len(boots))]
    hi = boots[min(len(boots) - 1, int(0.975 * len(boots)))]
    return {"ratio": statistics.median(ratios), "ci95": [lo, hi], "n": len(ratios)}


def _static_metrics(exe, events_path=None):
    """返回 (静态指标, 失败原因 | None)。

    反汇编工具缺失时静态列为空;原因交给调用方记入 `unavailable`,不静默省略。
    """
    metrics = {}
    error = None
    try:
        metrics.update(artifact_metrics.measure(exe))
    except (OSError, RuntimeError, ValueError) as failure:
        error = f"产物度量失败:{failure}"
    if events_path is not None:
        events = stdlib.summarize_events(events_path)
        if events:
            metrics["spills"] = events.get("spills")
            metrics["edits"] = events.get("edits")
            metrics["peak_live"] = events.get("peak_live")
    return metrics, error


def _runtime_campaign(exe, env, warmup, samples):
    """运行产物:warmup 后采样内核自计时;返回 (ns 列表, 归一化 stdout, 错误)。"""
    checksums = set()
    runtimes = []
    stdout = b""
    for round_index in range(warmup + samples):
        try:
            proc = subprocess.run(
                [str(exe)], cwd=ROOT, env=env,
                capture_output=True, timeout=60, check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as error:
            return runtimes, stdout, f"运行 {exe.name} 失败:{error}"
        stdout = _normalize_stdout(proc.stdout or b"")
        checksums.add(stdout)
        if proc.returncode != 0:
            return runtimes, stdout, f"{exe.name} 退出 {proc.returncode}:" \
                f" {(proc.stderr or b'').decode(errors='replace')[-500:]}"
        if round_index >= warmup:
            ns = _parse_time_ns(proc)
            if ns is None:
                return runtimes, stdout, f"{exe.name} stderr 缺少 time_ns 行"
            runtimes.append(ns)
    if len(checksums) != 1:
        return runtimes, stdout, f"{exe.name} 同一输入下输出不唯一(共 {len(checksums)} 种)"
    return runtimes, stdout, None


def _case(family, kernel, opt, status, metrics=None, reason="", exe=None, stdout=b""):
    case = {
        "family": family,
        "case": f"kernel:{kernel}",
        "opt": opt,
        "status": status,
        "reason": reason,
        "metrics": metrics or {},
    }
    if exe is not None:
        case["artifact"] = str(exe)
    if stdout:
        case["stdout_sha256"] = hashlib.sha256(stdout).hexdigest()
    return case


def _compile_and_time(tag_specs, env, workdir, compile_samples, compile_warmup,
                      runtime_warmup, runtime_samples):
    """tag_specs: [(tag, command_builder)]。交错执行编译,再逐产物计时。

    返回 {tag: {"compile_secs": [...], "runtime_ns": [...], "exe": Path,
    "stdout": bytes, "error": str|None, "events": bool, "event_path": Path|None}}。
    `events` 为真的家族在计时采样之后再**单独**编一次并打开 `FORGE_CODEGEN_EVENTS`
    取 spills/edits/peak_live:事件文件是追加写的,不能与多次编译共用;事件写盘
    也不该混进编译时间。
    """
    results = {}
    for tag, _builder in tag_specs:
        results[tag] = {"compile_secs": [], "runtime_ns": [], "exe": None,
                        "stdout": b"", "error": None, "events": tag == "forge",
                        "event_path": None}

    def abort(failed_tag):
        """一方编译失败则本组对比作废:另一方不能带着空数据被记成 ok。"""
        for other in results:
            if not results[other]["error"]:
                results[other]["error"] = f"本组对比未完成:{failed_tag} 编译失败,采样中止"
        return results

    def compile_once(tag, builder, round_label, round_env=env):
        seconds, proc = _timed(builder(workdir / f"{tag}.exe"), round_env)
        if proc.returncode != 0:
            results[tag]["error"] = (
                f"编译失败({tag},{round_label}):"
                f"{(proc.stderr or b'').decode(errors='replace')[-800:]}"
            )
            return None
        return seconds

    # warmup(不采样,但也要确认能编过;首轮承担冷缓存/杀软扫描等一次性成本)
    for warm in range(max(1, compile_warmup)):
        for tag, builder in tag_specs:
            if compile_once(tag, builder, f"warmup {warm + 1}") is None:
                return abort(tag)
    # 交错采样:偶数轮正序、奇数轮反序,抑制宿主漂移对一侧的单方面偏置
    for i in range(compile_samples):
        order = tag_specs if i % 2 == 0 else list(reversed(tag_specs))
        for tag, builder in order:
            seconds = compile_once(tag, builder, f"第 {i + 1} 轮")
            if seconds is None:
                return abort(tag)
            results[tag]["compile_secs"].append(seconds)
    # 事件采集编译(不计时):全新的事件文件,产物即最终被度量/运行的那一份
    for tag, builder in tag_specs:
        if not results[tag]["events"]:
            continue
        event_path = workdir / "events" / f"{tag}.jsonl"
        event_path.parent.mkdir(exist_ok=True)
        event_path.unlink(missing_ok=True)
        event_env = dict(env)
        event_env["FORGE_CODEGEN_EVENTS"] = str(event_path)
        if compile_once(tag, builder, "事件采集", event_env) is None:
            return abort(tag)
        results[tag]["event_path"] = event_path
    for tag, _builder in tag_specs:
        results[tag]["exe"] = workdir / f"{tag}.exe"
        ns, stdout, error = _runtime_campaign(
            results[tag]["exe"], env, runtime_warmup, runtime_samples
        )
        results[tag]["runtime_ns"] = ns
        results[tag]["stdout"] = stdout
        if error:
            results[tag]["error"] = error
    return results


def _note_unavailable(document, tool, reason):
    """按 tool 去重地记录不可用;同一工具已记录时保留更早(通常更具体)的原因。"""
    if not reason:
        return
    if any(item["tool"] == tool for item in document["unavailable"]):
        return
    document["unavailable"].append({"tool": tool, "reason": reason})


def run_kernels(document, requested_families, identity, kernels=KERNELS,
                opt_levels=("O0", "O2"), compile_warmup=1, compile_samples=9,
                runtime_warmup=RUNTIME_WARMUP, runtime_samples=RUNTIME_SAMPLES,
                workdir=None, backend=UNRESOLVED, backend_error=None):
    """执行 S3 内核对比,就地填充 document 的 cases/comparisons/unavailable。

    `backend`/`backend_error`:调用方已解析过的 release 后端与其失败原因
    (`cmd_full` 让整程序对比与内核对比共用同一份 dylib);缺省时自行构建。

    返回 ok 用例数(部分家族 unavailable 不算失败,原因已记录)。
    """
    env = base_env()
    workdir = Path(workdir) if workdir else ROOT / "target" / "perf" / "kernels"

    tools = identity["tools"]
    rustc_ok = tools["rustc"]["status"] == "ok"
    gcc = tools["gcc"].get("path") if tools["gcc"].get("status") == "ok" else None
    ok_count = 0

    need_rustc = any(f in requested_families for f in ("forge", "llvm"))
    if need_rustc and not rustc_ok:
        _note_unavailable(document, "rustc", tools["rustc"].get("reason", "rustc 不可用"))
    if "gcc" in requested_families and not gcc:
        _note_unavailable(document, "gcc", tools["gcc"].get("reason", "gcc 不可用"))
    if "forge" in requested_families:
        if not rustc_ok:
            backend_error = backend_error or "rustc 不可用,未构建 forge 后端"
        elif backend is UNRESOLVED:
            backend, backend_error = ensure_backend(env)
        if backend is None and not backend_error:
            backend_error = "没有可用的 forge 后端"
        # 被请求却跑不了的家族必须留痕(methodology §2),不能无声消失。
        _note_unavailable(document, "forge-backend", backend_error or "")

    for kernel in kernels:
        for opt in opt_levels:
            level = OPT_LEVELS[opt]
            stage = workdir / kernel / opt
            stage.mkdir(parents=True, exist_ok=True)
            tag_specs = []
            # 只加入被请求的 family:没请求的不测,请求了却跑不了的由 unavailable 说明。
            if "forge" in requested_families and rustc_ok and backend is not None:
                tag_specs.append(("forge", lambda out, k=kernel, l=level, b=backend: _rustc_command(k, l, out, b)))
            if "llvm" in requested_families and rustc_ok:
                tag_specs.append(("llvm", lambda out, k=kernel, l=level: _rustc_command(k, l, out, None)))
            if "gcc" in requested_families and gcc:
                tag_specs.append(("gcc", lambda out, k=kernel, l=level, g=gcc: _gcc_command(g, k, l, out)))
            if not tag_specs:
                continue
            try:
                results = _compile_and_time(
                    tag_specs, env, stage,
                    compile_samples, compile_warmup, runtime_warmup, runtime_samples,
                )
            except (OSError, subprocess.SubprocessError) as failure:
                # 超时/进程异常只影响这一组:各家族记 error,其它内核与档位继续。
                for tag, _builder in tag_specs:
                    document["cases"].append(
                        _case(tag, kernel, opt, "error", reason=f"编译或运行中断:{failure}")
                    )
                continue
            # 跨实现 checksum 必须一致(等价内核 + 正确 codegen 的联合信号)。
            # 只比成功跑完的产物:失败一方的残缺 stdout 不参与对拍。
            healthy = {
                tag: res["stdout"]
                for tag, res in results.items()
                if not res["error"] and res["stdout"]
            }
            if len(set(healthy.values())) > 1:
                detail = ", ".join(
                    f"{tag}={hashlib.sha256(out).hexdigest()[:12]}"
                    for tag, out in sorted(healthy.items())
                )
                for tag in healthy:
                    results[tag]["error"] = f"跨实现 checksum 不一致:{detail}"
            for tag, res in results.items():
                if res["error"]:
                    document["cases"].append(
                        _case(tag, kernel, opt, "error", reason=res["error"])
                    )
                    continue
                metrics = {
                    "compile_us": _dist(res["compile_secs"], 1e6),
                    "runtime_ns_per_iter": _dist(res["runtime_ns"]),
                }
                static, static_error = _static_metrics(res["exe"], res["event_path"])
                metrics.update(static)
                if static_error:
                    # 反汇编工具缺失是一次性环境问题:按工具记一条,不逐用例刷屏。
                    _note_unavailable(document, "artifact-metrics", static_error)
                document["cases"].append(
                    _case(tag, kernel, opt, "ok", metrics=metrics,
                          exe=res["exe"], stdout=res["stdout"])
                )
                ok_count += 1
            # 配对比值(只在两侧都 ok 时)
            for a_tag, b_tag, verdict in (
                ("forge", "llvm", "forge/llvm 同源 Rust 内核,比值 = forge/llvm"),
                ("forge", "gcc", "跨语言等价内核(C),比值 = forge/gcc"),
                ("llvm", "gcc", "跨语言等价内核(C),比值 = llvm-rustc/gcc"),
            ):
                a, b = results.get(a_tag), results.get(b_tag)
                if not a or not b or a["error"] or b["error"]:
                    continue
                for metric, key, scale in (
                    ("compile_us", "compile_secs", 1e6),
                    ("runtime_ns_per_iter", "runtime_ns", 1.0),
                ):
                    ratio = _paired_ratio(
                        [v * scale for v in a[key]], [v * scale for v in b[key]]
                    )
                    if ratio:
                        document["comparisons"].append({
                            "a": f"{a_tag}/{kernel}/{opt}",
                            "b": f"{b_tag}/{kernel}/{opt}",
                            "metric": metric,
                            "ratio": ratio["ratio"],
                            "ci95": ratio["ci95"],
                            "n": ratio["n"],
                            "verdict": verdict,
                        })
    # cranelift:harness 内等价 IR 构建,JIT 编译计时 + 调用自计时(§1 第 2 行)。
    # 它的 checksum 与已编译家族的同名用例对拍:手工翻译的 IR 不许悄悄算错。
    if "cranelift" in requested_families:
        if not _HARNESS_EXE.is_file():
            _note_unavailable(
                document, "cranelift-harness",
                "perf/harness 未构建:先 cargo build --release --manifest-path perf/harness/Cargo.toml",
            )
        else:
            reference = {
                (c["case"], c["opt"]): c["stdout_sha256"]
                for c in document["cases"]
                if c["status"] == "ok" and c.get("stdout_sha256")
            }
            ok_count += _run_cranelift(document, kernels, opt_levels, env,
                                       runtime_warmup, runtime_samples, reference)
    return ok_count


def _run_cranelift(document, kernels, opt_levels, env, runtime_warmup, runtime_samples,
                   reference):
    ok_count = 0
    for kernel in kernels:
        for opt in opt_levels:
            checksums = set()
            compile_ns = []
            runtime_ns = []
            error = None
            stdout = b""
            for round_index in range(runtime_warmup + runtime_samples):
                try:
                    proc = subprocess.run(
                        [str(_HARNESS_EXE), kernel, opt],
                        cwd=ROOT, env=env, capture_output=True, timeout=120, check=False,
                    )
                except (OSError, subprocess.TimeoutExpired) as failure:
                    error = f"harness 运行失败:{failure}"
                    break
                stdout = _normalize_stdout(proc.stdout or b"")
                checksums.add(stdout)
                if proc.returncode != 0:
                    error = (f"harness 退出 {proc.returncode}:"
                             f"{(proc.stderr or b'').decode(errors='replace')[-500:]}")
                    break
                match_compile = re.search(rb"compile_ns=(\d+)", proc.stderr or b"")
                match_runtime = re.search(rb"time_ns=(\d+)", proc.stderr or b"")
                if not match_compile or not match_runtime:
                    error = "harness stderr 缺少 compile_ns/time_ns 行"
                    break
                if round_index >= runtime_warmup:
                    compile_ns.append(int(match_compile.group(1)) / 1000.0)
                    runtime_ns.append(int(match_runtime.group(1)))
            if error is None and len(checksums) != 1:
                error = f"同一输入下输出不唯一(共 {len(checksums)} 种)"
            digest = hashlib.sha256(stdout).hexdigest()
            expected = reference.get((f"kernel:{kernel}", opt))
            if error is None and expected and digest != expected:
                # 与已编译家族不一致:手工翻译的 IR 或其降低有误,不能当数字报出。
                error = f"跨实现 checksum 不一致:cranelift={digest[:12]} 其它实现={expected[:12]}"
            if error:
                document["cases"].append(
                    _case("cranelift", kernel, opt, "error", reason=error)
                )
                continue
            metrics = {
                "compile_us": _dist(compile_ns),
                "runtime_ns_per_iter": _dist(runtime_ns),
            }
            document["cases"].append(
                _case("cranelift", kernel, opt, "ok", metrics=metrics, stdout=stdout)
            )
            ok_count += 1
    return ok_count
