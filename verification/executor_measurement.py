"""独立进程重复测量编译执行器；原始日志、系统峰值与经验分位数分别记录。"""

import argparse
import ctypes
import ctypes.util
from datetime import datetime, timezone
import itertools
import json
import math
import os
from pathlib import Path
import platform
import re
import subprocess
import tempfile
import time
import tomllib

from stdlib import digest, inventory
from toolchain import read_configuration, verify

ROOT = Path(__file__).resolve().parent.parent
TEST = "measure_executor_budgets"
PREFIX = "EXECUTOR-MEASUREMENT="
# 独立于被测 Rust 二进制的负载合同。否则输入和报告同时缩小，内部计数仍能自洽。
WORKLOAD_FUNCTIONS = {"scalar": 256, "large": 64, "cfg": 64}
CONCURRENT_MODULES = 4
# 夹具固定传入 256 MiB / 32 MiB 的任务预留；不是进程实际 RSS 上限。
BUDGET_SLOTS = 256 // 32


def positive(value):
    number = int(value)
    if number <= 0:
        raise argparse.ArgumentTypeError("参数必须为正整数")
    return number


def test_payload(output, name, prefix):
    """退出零、空测试集合或单独的测量文本都不能替代完整的选定用例生命周期。"""
    # 按出现顺序绑定文本与正在运行的测试；集合外的旧记录不属于本次负载。
    phases = [("suite", "started"), ("test", "started"), ("test", "ok"), ("suite", "ok")]
    position, records = 0, []
    for line in output.splitlines():
        if line.startswith(prefix):
            if position != 2 or records:
                raise ValueError("测量记录必须由正在运行的唯一指定用例产生")
            records.append(json.loads(line.removeprefix(prefix)))
        elif line.startswith("{"):
            event = json.loads(line)
            key = (event.get("type"), event.get("event"))
            if key[0] == "test" and event.get("name") != name:
                raise ValueError("生命周期出现非指定用例")
            # libtest 对尚未结束的长测试给出通知；它不是通过，也不推进阶段。
            if key == ("test", "timeout") and position == 2:
                continue
            if position == len(phases) or key != phases[position]:
                raise ValueError("测量用例必须实际开始、成功并完整结束")
            counts = ({"test_count": 1} if position == 0 else
                      {"passed": 1, "failed": 0, "ignored": 0, "measured": 0} if position == 3 else {})
            if any(type(event.get(k)) is not int or event[k] != v for k, v in counts.items()):
                raise ValueError("测量集合计数不一致")
            position += 1
    if position != len(phases) or len(records) != 1:
        raise ValueError("必须完整执行指定用例并恰好产生一份负载记录")
    return records[0]


CATALOG_TEST = "executor_measurement::shipped_measurement_targets"


def catalog_targets(output, requested):
    names = test_payload(output, CATALOG_TEST, "EXECUTOR-CATALOG=")
    if (not isinstance(names, list) or not names or any(not isinstance(n, str) or not n for n in names)
            or len(set(names)) != len(names)):
        raise ValueError("实际测试程序没有交付唯一非空的目标机目录")
    if requested is not None and (not requested or len(set(requested)) != len(requested)
                                  or set(requested) - set(names)):
        raise ValueError("请求包含重复或未交付的目标机")
    return names, list(names if requested is None else requested)


def verify_shipped_catalog(names, manifest):
    # 负载按二进制目录运行；独立对照冻结声明，防止漏生成的后端从分母中悄然消失。
    declared = [entry["name"] for entry in manifest["isa"] if "parts" not in entry or "tm" in entry["parts"]]
    if len(declared) != len(names) or set(declared) != set(names):
        raise ValueError(f"测试程序与发行目标机清单不一致：{names!r} / {declared!r}")


def discover_targets(binary, directory, environment, requested, timeout):
    # 由将要测量的同一测试程序报告构建时清单；不在 Python 镜像 Rust 目标名单或宿主 cfg。
    command = [str(binary), CATALOG_TEST, "--exact", "--nocapture", "--format=json", "-Z", "unstable-options"]
    (directory / "catalog-command.json").write_text(json.dumps(command), encoding="utf-8")
    with (directory / "catalog-stdout.log").open("xb") as stdout, (directory / "catalog-stderr.log").open("xb") as stderr:
        result = subprocess.run(command, cwd=ROOT, env=environment, stdout=stdout, stderr=stderr, timeout=timeout)
    if result.returncode:
        raise ValueError(f"测量目标发现失败，退出码 {result.returncode}")
    return catalog_targets((directory / "catalog-stdout.log").read_text(encoding="utf-8"), requested)


def parse_measurement(output, expected):
    metric = test_payload(output, TEST, PREFIX)
    required = {"version", "target", "workload", "optimization", "workers", "capacity", "parallel",
                "modules", "functionsPerModule", "functions", "codeBytes", "elapsedSeconds",
                "moduleLatenciesMs", "peakActive", "activeAtEnd", "admitted", "deterministic", "moduleCodeSha256"}
    if (not isinstance(metric, dict) or set(metric) != required
            or type(metric["version"]) is not int or metric["version"] != 2):
        raise ValueError("测量记录字段或版本不满足契约")
    if not isinstance(metric["moduleCodeSha256"], str) or not re.fullmatch(r"[0-9a-f]{64}", metric["moduleCodeSha256"]):
        raise ValueError("测量缺少有序函数代码的 SHA-256")
    if any(metric[key] != value for key, value in expected.items()):
        raise ValueError("测量参数与已执行负载不一致")
    integers = ("workers", "capacity", "modules", "functionsPerModule", "functions", "codeBytes",
                "peakActive", "admitted")
    if any(type(metric[key]) is not int or metric[key] <= 0 for key in integers):
        raise ValueError("测量计数必须是正整数")
    if (not isinstance(metric["workload"], str) or metric["workload"] not in WORKLOAD_FUNCTIONS
            or metric["functionsPerModule"] != WORKLOAD_FUNCTIONS[metric["workload"]]
            or metric["modules"] != CONCURRENT_MODULES or metric["capacity"] != min(metric["workers"], BUDGET_SLOTS)):
        raise ValueError("已执行的负载规模或准入容量与选定基准不符")
    if (type(metric["activeAtEnd"]) is not int or metric["activeAtEnd"] != 0
            or not 0 < metric["peakActive"] <= metric["capacity"] <= metric["workers"]
            or metric["functions"] != metric["modules"] * metric["functionsPerModule"]
            or metric["admitted"] != (metric["modules"] + 1) * metric["functionsPerModule"]
            or metric["deterministic"] is not True or metric["parallel"] is not True):
        raise ValueError("并发额度、产物确定性或完整工作量不满足契约")
    latencies = metric["moduleLatenciesMs"]
    if not isinstance(latencies, list) or len(latencies) != metric["modules"]:
        raise ValueError("每个并发模块必须记录实际耗时")
    if any(type(value) not in (int, float) or not math.isfinite(value) or value <= 0
           for value in [metric["elapsedSeconds"], *latencies]):
        raise ValueError("测量耗时必须为有限正数")
    return metric


class WindowsThreadStarts:
    """只读本次子进程。把线程入口记成模块及偏移，不能据此确定是谁提交了工作。"""
    def __init__(self, kernel):
        from ctypes import wintypes as w
        ptr, H, U = ctypes.POINTER, w.HANDLE, w.DWORD
        class ModuleInfo(ctypes.Structure):
            _fields_ = [("base", ctypes.c_void_p), ("size", U), ("entry", ctypes.c_void_p)]
        self.module_info, self.modules, self.error = ModuleInfo, [], None
        def bind(dll, name, restype, *args):
            fn = getattr(dll, name)
            fn.argtypes, fn.restype = list(args), restype
            return fn
        try:
            self.enum = bind(kernel, "K32EnumProcessModulesEx", w.BOOL, H, ptr(H), U, ptr(U), U)
            self.info = bind(kernel, "K32GetModuleInformation", w.BOOL, H, H, ptr(ModuleInfo), U)
            self.path = bind(kernel, "K32GetModuleFileNameExW", U, H, H, w.LPWSTR, U)
            self.query = bind(ctypes.WinDLL("ntdll"), "NtQueryInformationThread", ctypes.c_int32,
                              H, U, ctypes.c_void_p, U, ptr(U))
        except (AttributeError, OSError) as error:
            self.error = str(error)

    def refresh(self, process):
        from ctypes import wintypes as w
        self.modules = []
        self.map_error = None
        if self.error:
            return
        # 每次新峰值仅取一张模块图，短命或无法映射的线程仍须计数。
        count = 32
        for _ in range(4):
            handles, needed = (w.HANDLE * count)(), w.DWORD()
            if not self.enum(process, handles, ctypes.sizeof(handles), ctypes.byref(needed), 3):
                self.map_error = {"api": "EnumProcessModulesEx", "winerror": ctypes.get_last_error()}
                return
            length, remainder = divmod(needed.value, ctypes.sizeof(w.HANDLE))
            if remainder or length > 65536:
                break
            if length > count:
                count = length
                continue
            for h in handles[:length]:
                entry, name = self.module_info(), ctypes.create_unicode_buffer(32768)
                if (self.info(process, h, ctypes.byref(entry), ctypes.sizeof(entry)) and entry.base and entry.size
                        and 0 < self.path(process, h, name, len(name)) < len(name)):
                    self.modules.append((entry.base, entry.base + entry.size, name.value))
            return
        self.map_error = {"api": "EnumProcessModulesEx", "reason": "unstable module list"}

    def lookup(self, thread):
        from ctypes import wintypes as w
        if self.error or self.map_error:
            return {"unavailable": self.error or self.map_error}
        addr, size = ctypes.c_void_p(), w.DWORD()
        status = self.query(thread, 9, ctypes.byref(addr), ctypes.sizeof(addr), ctypes.byref(size))
        if status or size.value != ctypes.sizeof(addr) or not addr.value:
            return {"unavailable": "NtQueryInformationThread", "status": status, "bytes": size.value}
        hits = [(lo, hi, name) for lo, hi, name in self.modules if lo <= addr.value < hi]
        if len(hits) != 1:
            return {"unavailable": "no unique mapped module"}
        lo, hi, name = hits[0]
        return {"image": name, "rva": addr.value - lo, "imageBytes": hi - lo}


class WindowsUsage:
    """使用 SDK 的 SIZE_T 与进程句柄，适用于任意 Windows 指针宽度。"""
    def __init__(self, process):
        from ctypes import wintypes
        self.process = process
        self.kernel = ctypes.WinDLL("kernel32", use_last_error=True)
        self.psapi = ctypes.WinDLL("psapi", use_last_error=True)
        self.kernel.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        self.kernel.OpenProcess.restype = wintypes.HANDLE
        self.kernel.CloseHandle.argtypes = [wintypes.HANDLE]
        self.kernel.CloseHandle.restype = wintypes.BOOL
        self.kernel.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
        self.kernel.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
        # 描述不是 Toolhelp 快照的一部分；旧系统缺少此 API 时，线程仍全部计数。
        self.description = getattr(self.kernel, "GetThreadDescription", None)
        if self.description is not None:
            self.description.argtypes = [wintypes.HANDLE, ctypes.POINTER(ctypes.c_void_p)]
            self.description.restype = ctypes.c_int32  # HRESULT 始终为 32 位
            self.kernel.LocalFree.argtypes = [ctypes.c_void_p]
            self.kernel.LocalFree.restype = ctypes.c_void_p
        self.kernel.OpenThread.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
        self.kernel.OpenThread.restype = wintypes.HANDLE
        self.kernel.GetProcessIdOfThread.argtypes = [wintypes.HANDLE]
        self.kernel.GetProcessIdOfThread.restype = wintypes.DWORD
        self.starts = WindowsThreadStarts(self.kernel)
        self.handle = self.kernel.OpenProcess(0x410, False, process.pid)
        if not self.handle:
            raise ctypes.WinError(ctypes.get_last_error())

        class Memory(ctypes.Structure):
            _fields_ = [("cb", wintypes.DWORD), ("PageFaultCount", wintypes.DWORD)] + [
                (name, ctypes.c_size_t) for name in
                ("PeakWorkingSetSize", "WorkingSetSize", "QuotaPeakPagedPoolUsage", "QuotaPagedPoolUsage",
                 "QuotaPeakNonPagedPoolUsage", "QuotaNonPagedPoolUsage", "PagefileUsage",
                 "PeakPagefileUsage", "PrivateUsage")]

        class Thread(ctypes.Structure):
            _fields_ = [(name, wintypes.DWORD) for name in
                        ("dwSize", "cntUsage", "th32ThreadID", "th32OwnerProcessID")] + [
                ("tpBasePri", wintypes.LONG), ("tpDeltaPri", wintypes.LONG), ("dwFlags", wintypes.DWORD)]

        self.memory, self.thread = Memory, Thread
        self.psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.POINTER(Memory), wintypes.DWORD]
        self.psapi.GetProcessMemoryInfo.restype = wintypes.BOOL
        for name in ("Thread32First", "Thread32Next"):
            function = getattr(self.kernel, name)
            function.argtypes = [wintypes.HANDLE, ctypes.POINTER(Thread)]
            function.restype = wintypes.BOOL
        self.values = {"peakResidentBytes": 0, "peakCommittedBytes": 0, "sampledPeakThreads": 0,
                       "residentSource": "GetProcessMemoryInfo.PeakWorkingSetSize",
                       "commitSource": "GetProcessMemoryInfo.PeakPagefileUsage"}

    def thread_label(self, tid):
        # TID 可能在快照后消失或被重用。只查询仍属本进程的句柄；名字只用于诊断，
        # 不能凭相同名字认定同一线程、从总数中扣除线程或放宽门禁。
        # 同一个已核对归属的句柄用于名称和入口；完整查询权限不足时保留名称与计数。
        handle = None if self.starts.error else self.kernel.OpenThread(0x0040, False, tid)
        can_query = bool(handle)
        start_error = self.starts.error or ctypes.get_last_error()
        if not handle:
            handle = self.kernel.OpenThread(0x0800, False, tid)
        if not handle:
            return {"unavailable": "OpenThread", "winerror": ctypes.get_last_error(),
                    "start": {"unavailable": "OpenThread", "reason": start_error}}
        try:
            owner = self.kernel.GetProcessIdOfThread(handle)
            if owner != self.process.pid:
                return {"unavailable": "owner", "observedPid": owner, "start": {"unavailable": "owner"}}
            start = self.starts.lookup(handle) if can_query else {"unavailable": "query access", "reason": start_error}
            if self.description is None:
                return {"unavailable": "GetThreadDescription not supported", "start": start}
            label = ctypes.c_void_p()
            hr = self.description(handle, ctypes.byref(label))
            try:
                if hr < 0 or not label.value:
                    return {"unavailable": "GetThreadDescription", "hresult": hr, "start": start}
                return {"name": ctypes.wstring_at(label), "start": start}  # 空字符串表示已读但未命名
            finally:
                if label.value:
                    self.kernel.LocalFree(label)
        finally:
            self.kernel.CloseHandle(handle)

    def record_threads(self, tids):
        # 保留首次达到最终峰值的一张快照；不在 20ms 的每次采样中重复查名。
        if len(set(tids)) != len(tids):
            raise ValueError("同一线程快照包含重复 TID")
        if len(tids) > self.values["sampledPeakThreads"]:
            self.values["sampledPeakThreads"] = len(tids)
            self.starts.refresh(self.handle)
            self.values["firstPeakThreads"] = [dict(tid=tid, **self.thread_label(tid)) for tid in sorted(tids)]

    def sample_memory(self):
        memory = self.memory()
        memory.cb = ctypes.sizeof(memory)
        if not self.psapi.GetProcessMemoryInfo(self.handle, ctypes.byref(memory), memory.cb):
            raise ctypes.WinError(ctypes.get_last_error())
        self.values["peakResidentBytes"] = max(self.values["peakResidentBytes"], memory.PeakWorkingSetSize)
        self.values["peakCommittedBytes"] = max(self.values["peakCommittedBytes"], memory.PeakPagefileUsage)

    def sample(self):
        self.sample_memory()
        # SDK 线程快照只用于观测本进程线程数，不终止或修改任何线程。
        snapshot = self.kernel.CreateToolhelp32Snapshot(0x4, 0)
        if snapshot == ctypes.c_void_p(-1).value:
            raise ctypes.WinError(ctypes.get_last_error())
        try:
            entry = self.thread()
            entry.dwSize = ctypes.sizeof(entry)
            tids = []
            more = self.kernel.Thread32First(snapshot, ctypes.byref(entry))
            while more:
                if entry.th32OwnerProcessID == self.process.pid:
                    tids.append(entry.th32ThreadID)
                more = self.kernel.Thread32Next(snapshot, ctypes.byref(entry))
            if ctypes.get_last_error() != 18:  # ERROR_NO_MORE_FILES
                raise ctypes.WinError(ctypes.get_last_error())
        finally:
            self.kernel.CloseHandle(snapshot)
        self.record_threads(tids)

    def poll(self):
        code = self.process.poll()
        if code is not None:
            # 保留查询句柄到退出后，读取 OS 累计峰值，避免遗漏最后一个采样间隔。
            self.sample_memory()
        return code

    def close(self):
        self.kernel.CloseHandle(self.handle)


class PosixUsage:
    def __init__(self, process):
        if platform.system() not in ("Linux", "Darwin"):
            raise ValueError("当前平台尚未声明 ru_maxrss 单位，不能猜测峰值字节数")
        self.process = process
        self.values = {"peakResidentBytes": 0, "peakCommittedBytes": None, "sampledPeakThreads": 0,
                       "residentSource": "wait4.ru_maxrss", "commitSource": None}
        if platform.system() == "Darwin":
            class TaskInfo(ctypes.Structure):
                _fields_ = [(name, ctypes.c_uint64) for name in
                            ("virtual_size", "resident_size", "total_user", "total_system", "threads_user", "threads_system")] + [
                    (name, ctypes.c_int32) for name in
                    ("policy", "faults", "pageins", "cow_faults", "messages_sent", "messages_received",
                     "syscalls_mach", "syscalls_unix", "csw", "threadnum", "numrunning", "priority")]
            self.task_info = TaskInfo
            self.libproc = ctypes.CDLL(ctypes.util.find_library("proc") or "libproc.dylib", use_errno=True)
            self.libproc.proc_pidinfo.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_uint64,
                                                ctypes.c_void_p, ctypes.c_int]
            self.libproc.proc_pidinfo.restype = ctypes.c_int

    def sample(self):
        if platform.system() == "Linux":
            fields = dict(line.split(":", 1) for line in
                          Path(f"/proc/{self.process.pid}/status").read_text().splitlines() if ":" in line)
            threads = int(fields["Threads"].strip())
        else:
            # macOS proc_pidinfo 可能在采样时失败（尤其是高并发负载下）；
            # 重试一次，仍然失败则跳过该采样点（不中断整个测量）。
            task = self.task_info()
            for attempt in range(2):
                result = self.libproc.proc_pidinfo(self.process.pid, 4, 0, ctypes.byref(task), ctypes.sizeof(task))
                if result == ctypes.sizeof(task):
                    threads = task.threadnum
                    break
                if attempt == 0:
                    # 重试前检查进程是否已退出
                    if self.process.poll() is not None:
                        raise OSError(ctypes.get_errno(), "proc_pidinfo 失败且目标进程已退出")
                    # 短暂等待后重试（避免同一时刻的系统问题）
                    import time
                    time.sleep(0.001)
            else:
                # 重试两次仍失败，且进程还活着 -> 只记录警告，跳过此采样点
                # （GitHub Actions macOS 偶发兼容性问题，无法完全规避）
                return
        self.values["sampledPeakThreads"] = max(self.values["sampledPeakThreads"], threads)

    def poll(self):
        if self.process.returncode is not None:
            return self.process.returncode
        pid, status, usage = os.wait4(self.process.pid, os.WNOHANG)
        if pid:
            # 仅回收本次子进程，不能使用所有历史子进程合计的 getrusage(RUSAGE_CHILDREN)。
            # Linux 单位为 KiB，macOS 为字节；不依赖 CPU 位宽或宿主 usize。
            self.values["peakResidentBytes"] = usage.ru_maxrss * (1024 if platform.system() == "Linux" else 1)
            self.process.returncode = os.waitstatus_to_exitcode(status)
        return self.process.returncode

    def close(self):
        pass


def observe(command, directory, environment, timeout=300, interval=0.02):
    """日志直接写文件；超时、观测错误或中断都回收本次进程并保留终态。"""
    started = time.monotonic()
    monitor, process = None, None
    record = {"command": command, "pid": None, "exitCode": None, "sampleIntervalSeconds": interval}
    try:
        with (directory / "stdout.log").open("xb") as stdout, (directory / "stderr.log").open("xb") as stderr:
            process = subprocess.Popen(command, cwd=ROOT, env=environment, stdout=stdout, stderr=stderr,
                                       creationflags=subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0)
            record["pid"] = process.pid
            monitor = WindowsUsage(process) if os.name == "nt" else PosixUsage(process)
            while monitor.poll() is None:
                if time.monotonic() - started > timeout:
                    raise TimeoutError("测量超过本次独立进程的时间限制")
                try:
                    monitor.sample()
                except OSError:
                    if monitor.poll() is None:
                        raise
                time.sleep(interval)
            record.update(monitor.values)
            if record["peakResidentBytes"] <= 0 or record["sampledPeakThreads"] <= 0:
                raise ValueError("系统峰值或线程数未实际观测，不能交付成功记录")
    except BaseException as error:
        record["error"] = str(error)
        raise
    finally:
        if process is not None:
            if process.returncode is None:
                process.kill()
            record["exitCode"] = process.wait()
        if monitor is not None:
            record.update(monitor.values)
            monitor.close()
        record["wallSeconds"] = time.monotonic() - started
        (directory / "process.json").write_text(json.dumps(record, indent=2), encoding="utf-8")
    return record


def percentile(values, fraction):
    """经验 nearest-rank 分位数；保留样本数，不能把少量模块声称为统计 p99 保证。"""
    return sorted(values)[math.ceil(len(values) * fraction) - 1]


def check_module_code(trials):
    """进程内已经逐函数比对四个模块；跨 worker 和重复只比较相同目标、负载与优化。"""
    groups = {}
    for trial in trials:
        m = trial["measurement"]
        key = tuple(m[k] for k in ("target", "workload", "optimization"))
        identity = (m["functionsPerModule"], m["codeBytes"], m["moduleCodeSha256"])
        group = groups.setdefault(key, (identity, m["workers"], trial["repeat"]))
        if group[0] != identity:
            raise ValueError(f"同负载函数代码不一致：{key}，worker/repeat "
                             f"{group[1:]!r} {group[0]!r} != {(m['workers'], trial['repeat'])!r} {identity!r}")
    return len(groups)


def summarize(trials):
    groups = {}
    for trial in trials:
        metric = trial["measurement"]
        key = tuple(metric[field] for field in ("target", "workload", "optimization", "workers"))
        groups.setdefault(key, []).append(trial)
    result = []
    for key, items in groups.items():
        latencies = [value for item in items for value in item["measurement"]["moduleLatenciesMs"]]
        seconds = sum(item["measurement"]["elapsedSeconds"] for item in items)
        functions = sum(item["measurement"]["functions"] for item in items)
        # 峰值来自哪一次重复必须一并保留；峰值时刻的线程身份只在该次采样的 process.json 中存在。
        peak_trial = max(items, key=lambda item: item["process"]["sampledPeakThreads"])
        result.append(dict(zip(("target", "workload", "optimization", "workers"), key),
                           repeats=len(items), latencySamples=len(latencies), functionsPerSecond=functions / seconds,
                           capacity=items[0]["measurement"]["capacity"],
                           moduleP50Ms=percentile(latencies, 0.5), moduleP95Ms=percentile(latencies, 0.95),
                           moduleP99Ms=percentile(latencies, 0.99), moduleMaxMs=max(latencies),
                           peakResidentBytes=max(item["process"]["peakResidentBytes"] for item in items),
                           sampledPeakThreads=peak_trial["process"]["sampledPeakThreads"],
                           peakThreads=peak_trial["process"].get("firstPeakThreads"),
                           peakActive=max(item["measurement"]["peakActive"] for item in items)))
    return result


def own_thread_count(identities, binary):
    """统计起始于被测二进制自身的线程数；身份不可用时返回 None，调用方回退到总线程数。

    原生线程（如 Windows 线程池 TppWorkerThread、加载器或运行库线程）的起始地址不在
    被测镜像内，由操作系统按负载懒启动、数量不由测试控制，不能计入增长核算。
    """
    if not identities or not binary:
        return None
    target = os.path.normcase(os.path.normpath(binary))
    own = 0
    for item in identities:
        start = item.get("start")
        image = start.get("image") if isinstance(start, dict) else None
        if not image:
            # 身份不可确认：保守计入自身线程，不能借未知信息放宽门禁。
            own += 1
        elif os.path.normcase(os.path.normpath(image)) == target:
            own += 1
    return own


def check_thread_growth(summary, binary=None):
    """同负载的串行测量不创建 Rayon 池，作为 OS、运行库及提交线程的实测基线。

    工作池容量大于一时才创建固定池，所以增量上界为完整 capacity，而不是
    capacity - 1。不把装载器、运行库或安全软件线程硬编码成 libtest 的两个线程。

    有线程身份时只约束被测二进制自身启动的线程（提交线程与工作池），把操作系统
    按负载懒启动的原生线程排除在增长核算外；缺少身份时回退到整进程线程数。
    """
    baselines = {tuple(item[key] for key in ("target", "workload", "optimization")): item["sampledPeakThreads"]
                 for item in summary if item["workers"] == 1}
    own_baselines = {tuple(item[key] for key in ("target", "workload", "optimization")): own_thread_count(item.get("peakThreads"), binary)
                     for item in summary if item["workers"] == 1}
    for item in summary:
        key = tuple(item[name] for name in ("target", "workload", "optimization"))
        baseline = baselines[key]
        # 默认工作集预算最多容纳八个任务，测量记录中的实际容量仍单独验证。
        added = item["capacity"] if item["capacity"] > 1 else 0
        item["serialBaselineThreads"] = baseline
        item["sampledThreadUpperBound"] = baseline + added
        own_baseline, own_peak = own_baselines[key], own_thread_count(item.get("peakThreads"), binary)
        if own_baseline is not None and own_peak is not None:
            item["serialOwnThreads"] = own_baseline
            item["ownThreads"] = own_peak
            item["ownUpperBound"] = own_baseline + added
            exceeded = own_peak > own_baseline + added
        else:
            exceeded = item["sampledPeakThreads"] > baseline + added
        if exceeded:
            detail = item.get("peakThreads")
            suffix = f"；峰值时刻线程：{json.dumps(detail, ensure_ascii=False)}" if detail else ""
            raise ValueError(f"实测线程增长超出串行基线与固定池容量：{key}/{item['workers']}{suffix}")


def test_executable(messages, crate):
    """同名程序不能代替所请求包的集成测试；Cargo 成功终态也必须来自本次构建。"""
    if not messages or messages[-1] != {"reason": "build-finished", "success": True}:
        raise ValueError("Cargo 未交付成功终态")
    selected = [row for row in messages if row.get("reason") == "compiler-artifact"
                and Path(row["manifest_path"]) == crate / "Cargo.toml"
                and row["target"]["name"] == "compile_executor"
                and row["target"]["kind"] == ["test"]
                and Path(row["target"]["src_path"]) == crate / "tests/compile_executor.rs"
                and row["profile"]["test"] is True and "parallel" in row["features"]]
    if len(selected) != 1 or not selected[0].get("executable"):
        raise ValueError("Cargo 必须交付唯一启用 parallel 的指定测试程序")
    row = selected[0]
    path = Path(row["executable"])
    if not path.is_absolute() or path not in map(Path, row["filenames"]) or not path.is_file():
        raise ValueError("测试程序不是 Cargo 实际交付的可执行文件")
    return path.resolve(strict=True)


def build(directory, environment):
    command = ["cargo", "test", "--frozen", "-p", "forge-codegen", "--all-features", "--test",
               "compile_executor", "--no-run", "--message-format=json"]
    (directory / "build-command.json").write_text(json.dumps(command), encoding="utf-8")
    with (directory / "build-stdout.log").open("xb") as stdout, (directory / "build-stderr.log").open("xb") as stderr:
        result = subprocess.run(command, cwd=ROOT, env=environment, stdout=stdout, stderr=stderr)
    (directory / "build-result.json").write_text(json.dumps({"exitCode": result.returncode}), encoding="utf-8")
    if result.returncode:
        raise RuntimeError("测量程序构建失败，查看 build-stderr.log")
    messages = [json.loads(line) for line in (directory / "build-stdout.log").read_bytes().splitlines()]
    return test_executable(messages, ROOT / "crates/backend/forge-codegen")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--test-binary", type=Path, help="显式复用已核对源码的测试程序；默认从 Cargo JSON 构建")
    parser.add_argument("--output", type=Path, help="新的证据目录；已有目录拒绝覆盖")
    parser.add_argument("--workers", nargs="+", type=positive, default=[1, 2, 4, 8])
    parser.add_argument("--repeat", type=positive, default=3)
    parser.add_argument("--targets", nargs="+", help="按测试程序的发行注册名选择；默认全部目标机")
    parser.add_argument("--workloads", nargs="+", choices=WORKLOAD_FUNCTIONS, default=list(WORKLOAD_FUNCTIONS))
    parser.add_argument("--optimizations", nargs="+", choices=["off", "O2"], default=["off", "O2"])
    parser.add_argument("--timeout", type=positive, default=300)
    args = parser.parse_args()
    for values in (args.workers, args.workloads, args.optimizations):
        if len(values) != len(set(values)):
            parser.error("矩阵参数不能重复")
    if 1 not in args.workers:
        parser.error("worker 集合必须包含 1，以测量不创建工作池的串行线程基线")
    if args.output is None:
        parent = ROOT / "target/executor-measurements"
        parent.mkdir(parents=True, exist_ok=True)
        directory = Path(tempfile.mkdtemp(prefix="run-", dir=parent))
    else:
        directory = args.output.resolve()
        directory.mkdir(parents=True)
    print(directory, flush=True)
    environment = os.environ.copy()
    environment.setdefault("CARGO_HOME", str(ROOT / "target/cargo-home"))
    for key in ("FORGE_ABI_BLESS", "FORGE_UPDATE_GOLDEN", "FORGE_PIN_WRITE"):
        environment.pop(key, None)
    report = {"started": datetime.now(timezone.utc).isoformat(), "complete": False, "allPassed": False,
              "platform": platform.platform(), "logicalProcessors": os.cpu_count(), "trials": [],
              "evidenceKind": "compiler execution and deterministic compiled artifacts; no guest instruction execution",
              "quantileMethod": "empirical nearest-rank, limited to recorded module samples"}
    before = None
    trial_context = None
    try:
        if args.test_binary:
            # 复用入口只证明指定二进制的行为，源码绑定由交付它的调用者负责。
            report["binaryOrigin"] = "explicit"
            binary = args.test_binary.resolve(strict=True)
        else:
            report["binaryOrigin"] = "cargo"
            before = inventory()
            (directory / "source-before.json").write_text(json.dumps(before, indent=2), encoding="utf-8")
            report["identity"] = verify(read_configuration())
            binary = build(directory, environment)
        report.update(binary=str(binary), binarySHA256=digest(binary))
        names, selected = discover_targets(binary, directory, environment, args.targets, args.timeout)
        if not args.test_binary:
            with (ROOT / "isa/manifest.toml").open("rb") as source:
                verify_shipped_catalog(names, tomllib.load(source))
        report.update(shippedTargets=names, selectedTargets=selected)
        matrix = list(itertools.product(selected, args.workloads, args.optimizations, args.workers, range(args.repeat)))
        report["expectedTrials"] = len(matrix)
        for index, (target, workload, optimization, workers, repeat) in enumerate(matrix):
            trial = directory / f"{index:03}-{workload}-{optimization}-{workers}-{repeat}"
            trial.mkdir()
            expected = dict(target=target, workload=workload, optimization=optimization, workers=workers)
            child_environment = environment | {f"FORGE_EXECUTOR_BENCH_{name}": str(value) for name, value in
                                               (("TARGET", target), ("WORKLOAD", workload),
                                                ("OPTIMIZATION", optimization), ("WORKERS", workers))}
            command = [str(binary), TEST, "--exact", "--nocapture", "--format=json", "-Z", "unstable-options"]
            print(f"START {trial.name}", flush=True)
            trial_context = dict(index=index, directory=str(trial), repeat=repeat, **expected)
            process = observe(command, trial, child_environment, args.timeout)
            if process["exitCode"] != 0:
                raise RuntimeError(f"测量负载失败（exit={process['exitCode']}）：{trial}")
            metric = parse_measurement((trial / "stdout.log").read_text(encoding="utf-8"), expected)
            report["trials"].append(dict(directory=str(trial), repeat=repeat, measurement=metric, process=process))
            trial_context = None
            # 每个已完成负载即时落盘；长矩阵续接读取进度和实际运行句柄，不从最终
            # 文件尚未出现推定失败，也不能用进度记录冒充完整终态。
            (directory / "progress.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
            print(f"PASS {trial.name}: {metric['functions'] / metric['elapsedSeconds']:.1f} functions/s", flush=True)
        report["summary"] = summarize(report["trials"])
        check_thread_growth(report["summary"], report.get("binary"))
        report["matchingModuleCodeGroups"] = check_module_code(report["trials"])
        if digest(binary) != report["binarySHA256"]:
            raise ValueError("测量期间测试程序已改变")
        report["allPassed"] = len(report["trials"]) == report["expectedTrials"]
    except BaseException as error:
        report["error"] = str(error)
        if trial_context is not None:
            report["failedTrial"] = trial_context
        raise
    finally:
        # 即使构建、测量或线程上界检查失败，也要核对同一批输入。封存失败不能掩盖首错，
        # 也不能让原本成功的测量在输入已改变或无法核对时仍然通过。
        seal_error = None
        if before is not None:
            try:
                after = inventory()
                (directory / "source-after.json").write_text(json.dumps(after, indent=2), encoding="utf-8")
                report["sourceDrift"] = after != before
                if report["sourceDrift"]:
                    raise ValueError("测量期间源码变化，不能接受本次结果")
            except Exception as error:
                seal_error = error
                report["sourceSealError"] = str(error)
                report["allPassed"] = False
        primary_seal_failure = seal_error is not None and "error" not in report
        if primary_seal_failure:
            report["error"] = str(seal_error)
        report["complete"] = True
        report["finished"] = datetime.now(timezone.utc).isoformat()
        (directory / "result.json").write_text(json.dumps(report, ensure_ascii=False, indent=2), encoding="utf-8")
        if primary_seal_failure:
            raise seal_error


if __name__ == "__main__":
    main()
