"""拒绝空执行证据，并通过真实子进程验证 OS 峰值与超时回收。"""

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

from executor_measurement import PREFIX, TEST, check_thread_growth, observe, parse_measurement


class MeasurementTests(unittest.TestCase):
    def output(self, metric=None):
        metric = metric or dict(version=2, moduleCodeSha256="a" * 64, target="x86", workload="scalar", optimization="off",
                                workers=2, capacity=2, parallel=True, modules=4, functionsPerModule=256,
                                functions=1024, codeBytes=4096, elapsedSeconds=1.0,
                                moduleLatenciesMs=[100, 200, 300, 400], peakActive=2, activeAtEnd=0,
                                admitted=1280, deterministic=True)
        return "\n".join([json.dumps(dict(type="suite", event="started", test_count=1)),
                          json.dumps(dict(type="test", event="started", name=TEST)),
                          PREFIX + json.dumps(metric),
                          json.dumps(dict(type="test", event="ok", name=TEST)),
                          json.dumps(dict(type="suite", event="ok", passed=1, failed=0, ignored=0,
                                          measured=0, filtered_out=7))])

    def test_v2_requires_ordered_code_sha256(self):
        metric = parse_measurement(self.output(), {})
        for bad in [metric | {"version": 1}, {k: v for k, v in metric.items() if k != "moduleCodeSha256"},
                    *(metric | {"moduleCodeSha256": v} for v in [None, 1, "0" * 63, "0" * 65, "A" * 64, "x" * 64])]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                parse_measurement(self.output(bad), {})

    def test_equal_length_different_code_across_processes(self):
        from executor_measurement import check_module_code
        first = parse_measurement(self.output(), {})
        def trial(rep, **fields):
            return dict(repeat=rep, measurement=first | fields)
        base = trial(0, workers=1)
        self.assertEqual(check_module_code([base, trial(1, workers=8),
            trial(1, optimization="O2", moduleCodeSha256="b" * 64),
            trial(1, workload="cfg", moduleCodeSha256="c" * 64),
            trial(1, target="other", moduleCodeSha256="d" * 64)]), 4)
        for row in [trial(0, workers=8, moduleCodeSha256="b" * 64),
                    trial(1, workers=1, moduleCodeSha256="b" * 64)]:
            with self.subTest(row=row), self.assertRaisesRegex(ValueError, "同负载函数代码不一致"):
                check_module_code([base, row])

    def test_cargo_binds_manifest_source_kind_profile_features_and_delivery(self):
        from executor_measurement import test_executable
        with tempfile.TemporaryDirectory() as tmp:
            crate = Path(tmp).resolve()
            binary = crate / "artifact"
            binary.touch()
            target = dict(name="compile_executor", kind=["test"], src_path=str(crate / "tests/compile_executor.rs"))
            row = dict(reason="compiler-artifact", manifest_path=str(crate / "Cargo.toml"), target=target,
                       profile={"test": True}, features=["parallel"], filenames=[str(binary)], executable=str(binary))
            done = dict(reason="build-finished", success=True)
            wrong_package = row | {"manifest_path": str(crate / "other/Cargo.toml")}
            self.assertEqual(test_executable([wrong_package, row, done], crate), binary)
            for bad in ([wrong_package, done], [row], [row, done | {"success": False}], [row, row, done],
                        *([row | change, done] for change in (
                            {"target": target | {"src_path": "other.rs"}}, {"target": target | {"kind": ["bin"]}},
                            {"target": target | {"name": "other"}}, {"profile": {"test": False}}, {"features": []},
                            {"executable": None}, {"filenames": []},
                            {"filenames": [str(crate / "absent")], "executable": str(crate / "absent")}))):
                with self.subTest(bad=bad), self.assertRaises(ValueError):
                    test_executable(bad, crate)

    def test_catalog_must_cover_declared_machines_not_modules_or_host(self):
        from executor_measurement import verify_shipped_catalog
        manifest = {"isa": [{"name": "wide", "module": "impl64"},
                            {"name": "narrow", "parts": ["tm"]}, {"name": "tools", "parts": ["asm"]}]}
        verify_shipped_catalog(["narrow", "wide"], manifest)
        for bad in (["wide"], ["impl64", "narrow"], ["wide", "narrow", "tools"]):
            with self.subTest(names=bad), self.assertRaises(ValueError):
                verify_shipped_catalog(bad, manifest)

    def test_failed_build_seals_source_without_masking_original_error(self):
        import executor_measurement as runner
        from unittest.mock import patch
        for final in ({"ir": "after"}, OSError("cannot inventory")):
            with self.subTest(final=final), tempfile.TemporaryDirectory() as tmp:
                d = Path(tmp) / "evidence"
                with (patch.object(sys, "argv", ["measurement", "--output", str(d)]),
                      patch.object(runner, "inventory", side_effect=[{"ir": "before"}, final]),
                      patch.object(runner, "read_configuration"), patch.object(runner, "verify", return_value={}),
                      patch.object(runner, "build", side_effect=RuntimeError("first failure")),
                      self.assertRaisesRegex(RuntimeError, "first failure")):
                    runner.main()
                report = json.loads((d / "result.json").read_bytes())
                self.assertEqual(report["error"], "first failure")
                self.assertTrue(report["complete"])
                self.assertFalse(report["allPassed"])
                self.assertNotIn("failedTrial", report)
                if isinstance(final, dict):
                    self.assertEqual(json.loads((d / "source-after.json").read_bytes()), final)
                    self.assertTrue(report["sourceDrift"])
                else:
                    self.assertEqual(report["sourceSealError"], str(final))
                    self.assertNotIn("sourceDrift", report)

    def test_failed_trial_is_identified_but_never_counted_as_completed(self):
        import executor_measurement as runner
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / "evidence"
            with (patch.object(sys, "argv", ["measurement", "--output", str(d), "--test-binary", sys.executable]),
                  patch.object(runner, "discover_targets", return_value=(["narrow"], ["narrow"])),
                  patch.object(runner, "observe", return_value={"exitCode": 37}),
                  self.assertRaisesRegex(RuntimeError, "exit=37")):
                runner.main()
            report = json.loads((d / "result.json").read_bytes())
            self.assertEqual(report["failedTrial"], dict(index=0, directory=str(d.resolve() / "000-scalar-off-1-0"),
                                                        repeat=0, target="narrow", workload="scalar",
                                                        optimization="off", workers=1))
            self.assertEqual(report["trials"], [])
            self.assertFalse(report["allPassed"])
            self.assertFalse((d / "source-after.json").exists())

    def test_zero_test_success_is_not_a_measurement(self):
        empty = "\n".join([json.dumps(dict(type="suite", event="started", test_count=0)),
                           json.dumps(dict(type="suite", event="ok", passed=0, failed=0, ignored=0, measured=0))])
        with self.assertRaises(ValueError):
            parse_measurement(empty, {})

    def test_missing_or_duplicate_metrics_are_rejected(self):
        output = self.output()
        metric = next(line for line in output.splitlines() if line.startswith(PREFIX))
        for broken in (output.replace(metric, ""), output + "\n" + metric):
            with self.subTest(output=broken), self.assertRaises(ValueError):
                parse_measurement(broken, {})

    def test_selected_workload_and_released_budget_are_required(self):
        output = self.output()
        metric = parse_measurement(output, dict(workers=2, target="x86"))
        with self.assertRaises(ValueError):
            parse_measurement(output, dict(target="arm64"))
        for changed in (dict(activeAtEnd=1), dict(peakActive=3), dict(functions=1),
                        dict(deterministic=False), dict(parallel=False), dict(moduleLatenciesMs=[1]), dict(elapsedSeconds=float("nan")),
                        dict(version=True), dict(activeAtEnd=False), dict(admitted=1)):
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                parse_measurement(self.output(metric | changed), {})

    def test_internally_consistent_smaller_work_is_not_the_requested_benchmark(self):
        base = parse_measurement(self.output(), {})
        for changed in (dict(functionsPerModule=1, functions=4, admitted=5),
                        dict(modules=1, functions=256, admitted=512, moduleLatenciesMs=[100]),
                        dict(capacity=1, peakActive=1), dict(workload="unknown")):
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                parse_measurement(self.output(base | changed), {})
        # 超过任务内存槽数时，容量应受预算钳制，而不是硬等于请求的 workers。
        for workload, functions in (("scalar", 256), ("large", 64), ("cfg", 64)):
            metric = base | dict(workload=workload, workers=12, capacity=8, functionsPerModule=functions,
                                 functions=4 * functions, admitted=5 * functions)
            self.assertEqual(parse_measurement(self.output(metric), {})["capacity"], 8)
            with self.assertRaises(ValueError):
                parse_measurement(self.output(metric | {"capacity": 12}), {})

    def test_failed_or_ignored_lifecycle_cannot_publish_metrics(self):
        for event in ("failed", "ignored"):
            output = self.output().replace('"type": "test", "event": "ok"', f'"type": "test", "event": "{event}"')
            with self.subTest(event=event), self.assertRaises(ValueError):
                parse_measurement(output, {})

    def test_binary_catalog_not_host_or_python_target_list(self):
        from executor_measurement import CATALOG_TEST, catalog_targets
        def output(names):
            return self.output().replace(TEST, CATALOG_TEST).replace(
                next(line for line in self.output().splitlines() if line.startswith(PREFIX)),
                "EXECUTOR-CATALOG=" + json.dumps(names))
        names = ['custom32', 'backend "vendor"']
        self.assertEqual(catalog_targets(output(names), None), (names, names))
        self.assertEqual(catalog_targets(output(names), names[1:]), (names, names[1:]))
        for invalid in ([], [None], [""], names * 2, {}):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                catalog_targets(output(invalid), None)
        for requested in ([], ['absent'], names * 2):
            with self.subTest(requested=requested), self.assertRaises(ValueError):
                catalog_targets(output(names), requested)
        with self.assertRaises(ValueError):
            catalog_targets(output(names).replace('"passed": 1', '"passed": 0'), None)

    def test_payload_belongs_to_the_running_test(self):
        lines = self.output().splitlines()
        suite, start, record, passed, end = lines
        waiting = json.dumps(dict(type="test", event="timeout", name=TEST))
        self.assertEqual(parse_measurement("\n".join([suite, start, waiting, record, passed, end]), {})["version"], 2)
        for bad in ([record, suite, start, passed, end], [suite, start, passed, end, record],
                    [suite, waiting, start, record, passed, end],
                    [suite, start, waiting.replace(TEST, "other"), record, passed, end],
                    [suite.replace('"test_count": 1', '"test_count": true'), *lines[1:]],
                    [*lines[:-1], end.replace('"failed": 0', '"failed": false')]):
            with self.subTest(lines=bad), self.assertRaises(ValueError):
                parse_measurement("\n".join(bad), {})

    def test_real_child_peak_is_reported_after_exit(self):
        with tempfile.TemporaryDirectory() as temporary:
            payload = 32 * 1024 * 1024
            result = observe([sys.executable, "-c", f"import time; data=bytearray({payload}); data[::4096]=bytes([1])*({payload}//4096); time.sleep(0.2)"],
                             Path(temporary), os.environ.copy())
            self.assertEqual(result["exitCode"], 0)
            self.assertGreaterEqual(result["peakResidentBytes"], payload)
            self.assertGreater(result["sampledPeakThreads"], 0)

    def test_timeout_reaps_child_and_keeps_terminal_record(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            with self.assertRaises(TimeoutError):
                observe([sys.executable, "-c", "import time; time.sleep(10)"],
                        directory, os.environ.copy(), timeout=0.05)
            result = json.loads((directory / "process.json").read_text())
            self.assertIsInstance(result["pid"], int)
            self.assertIsNotNone(result["exitCode"])
            self.assertIn("error", result)
            if os.name == "posix":
                # 有终态记录还不够：父进程已回收该 PID，不能再收割一次。
                with self.assertRaises(ChildProcessError):
                    os.waitpid(result["pid"], os.WNOHANG)
            self.assertTrue((directory / "stdout.log").is_file())
            self.assertTrue((directory / "stderr.log").is_file())

    def test_peak_identity_does_not_change_count_or_replace_equal_peak(self):
        from executor_measurement import WindowsUsage
        monitor = object.__new__(WindowsUsage)
        monitor.values = {"sampledPeakThreads": 0}
        labels = {1: {"name": ""}, 7: {"name": "forge-compile-0"}, 9: {"unavailable": "owner"}}
        from unittest.mock import Mock
        monitor.starts, monitor.handle = Mock(), object()
        monitor.thread_label = labels.__getitem__
        monitor.record_threads([9, 1])
        monitor.record_threads([7, 9, 1])
        # 相同或更小的峰值不应二次查名；缺失的标签不能把总数降为二。
        monitor.record_threads([8, 7, 9])
        monitor.record_threads([8])
        self.assertEqual(monitor.values, {"sampledPeakThreads": 3,
                         "firstPeakThreads": [dict(tid=k, **v) for k, v in labels.items()]})
        self.assertEqual(monitor.starts.refresh.call_count, 2)
        with self.assertRaises(ValueError):
            monitor.record_threads([1, 1])

    def test_native_sampler_observes_a_live_worker(self):
        # 三个宿主共用“不允许跳过”的门禁，但系统可提供的证据不同：
        # Windows 快照包含 TID/描述；Linux procfs、Darwin libproc 提供线程数。
        if os.name == "nt":
            self.check_windows_peak_identity()
        else:
            self.check_posix_peak_count()

    def check_posix_peak_count(self):
        import threading
        from types import SimpleNamespace
        from executor_measurement import PosixUsage

        monitor = PosixUsage(SimpleNamespace(pid=os.getpid()))
        ready, release = threading.Event(), threading.Event()

        def hold_worker():
            ready.set()
            release.wait()

        monitor.sample()
        baseline = monitor.values["sampledPeakThreads"]
        self.assertGreater(baseline, 0)
        worker = threading.Thread(target=hold_worker)
        worker.start()
        try:
            self.assertTrue(ready.wait(5))
            monitor.sample()
            peak = monitor.values["sampledPeakThreads"]
            self.assertGreaterEqual(peak, baseline + 1)
        finally:
            release.set()
            worker.join()
        # 工作线程已经退出；之后的较低读数不能覆盖先前观测到的峰值。
        monitor.sample()
        self.assertEqual(monitor.values["sampledPeakThreads"], peak)

    def check_windows_peak_identity(self):
        import ctypes
        from ctypes import wintypes
        import threading
        from types import SimpleNamespace
        from executor_measurement import WindowsUsage
        mon = WindowsUsage(SimpleNamespace(pid=os.getpid()))
        try:
            if mon.description is None:
                mon.sample()
                rows = mon.values["firstPeakThreads"]
                self.assertIn(threading.get_native_id(), [r["tid"] for r in rows])
                self.assertTrue(all("unavailable" in r for r in rows))
                return
            # 只给本次夹具自己的新线程命名。等待显式事件，不用延时猜线程是否已就绪。
            kernel = mon.kernel
            kernel.GetCurrentThread.argtypes = []
            kernel.GetCurrentThread.restype = wintypes.HANDLE
            kernel.SetThreadDescription.argtypes = [wintypes.HANDLE, wintypes.LPCWSTR]
            kernel.SetThreadDescription.restype = ctypes.c_int32
            ready, release = threading.Event(), threading.Event()
            outcome = []
            def label():
                try:
                    outcome.append(kernel.SetThreadDescription(kernel.GetCurrentThread(), "peak-test-submitter"))
                finally:
                    ready.set()
                release.wait(10)
            worker = threading.Thread(target=label)
            worker.start()
            try:
                self.assertTrue(ready.wait(5))
                self.assertEqual(len(outcome), 1)
                self.assertGreaterEqual(outcome[0], 0)  # HRESULT 的非负值均为成功
                mon.sample()
                rows = mon.values["firstPeakThreads"]
                self.assertEqual(len(rows), mon.values["sampledPeakThreads"])
                selected, = [r for r in rows if r["tid"] == worker.native_id]
                self.assertEqual(selected["name"], "peak-test-submitter")
                # 不能把旧系统或不可查询线程当作零地址，也不能删减峰值计数。
                start = selected["start"]
                if "unavailable" not in start:
                    self.assertTrue(Path(start["image"]).is_absolute())
                    self.assertTrue(0 <= start["rva"] < start["imageBytes"])
            finally:
                release.set()
                worker.join()
        finally:
            mon.close()

    def test_os_thread_overhead_uses_the_measured_serial_baseline(self):
        # 运行库线程属于整进程观测；不能把它们算成违反函数预算的工作池线程。
        baseline = dict(target="x86", workload="scalar", optimization="off", workers=1,
                        capacity=1, sampledPeakThreads=9)
        parallel = baseline | dict(workers=8, capacity=8, sampledPeakThreads=17)
        check_thread_growth([baseline, parallel])
        self.assertEqual(parallel["sampledThreadUpperBound"], 17)
        with self.assertRaises(ValueError):
            check_thread_growth([baseline, parallel | dict(sampledPeakThreads=18)])

    def test_thread_violation_reports_peak_identity(self):
        # 峰值来自哪一次重复、当时有哪些线程，必须随摘要保留，并在越界时写进错误。
        from executor_measurement import summarize
        def metric(workers, capacity):
            return dict(version=2, moduleCodeSha256="a" * 64, target="x86", workload="scalar", optimization="off",
                        workers=workers, capacity=capacity, parallel=True, modules=4, functionsPerModule=256,
                        functions=1024, codeBytes=4096, elapsedSeconds=1.0, moduleLatenciesMs=[100, 200, 300, 400],
                        peakActive=capacity, activeAtEnd=0, admitted=1280, deterministic=True)
        identity = [dict(tid=9, name=""), dict(tid=7, name="forge-compile-0")]
        serial = dict(repeat=0, measurement=metric(1, 1), process=dict(peakResidentBytes=1, sampledPeakThreads=9))
        parallel = dict(repeat=1, measurement=metric(4, 4),
                        process=dict(peakResidentBytes=1, sampledPeakThreads=14, firstPeakThreads=identity))
        summary = summarize([serial, parallel])
        self.assertIsNone(next(item for item in summary if item["workers"] == 1)["peakThreads"])
        self.assertEqual(next(item for item in summary if item["workers"] == 4)["peakThreads"], identity)
        with self.assertRaises(ValueError) as caught:
            check_thread_growth(summary)
        self.assertIn("forge-compile-0", str(caught.exception))

    def test_native_os_threads_do_not_break_the_own_thread_bound(self):
        # 原生 OS 线程（如 Windows 线程池）按负载起落、不受测试控制；只约束自身线程。
        from executor_measurement import check_thread_growth
        binary = "C:\\run\\compile_executor.exe"
        def thread(tid, image, name=""):
            return dict(tid=tid, name=name, start=dict(image=image, rva=1, imageBytes=2))
        def own(tid):
            return thread(tid, binary)
        def native(tid):
            return thread(tid, "C:\\WINDOWS\\SYSTEM32\\ntdll.dll")
        # 基线 6 自身 + 3 原生 = 9；并行 10 自身(+4 池) + 4 原生(OS 多起 1) = 14。
        serial_ids = [own(i) for i in range(6)] + [native(100 + i) for i in range(3)]
        parallel_ids = [own(i) for i in range(10)] + [native(100 + i) for i in range(4)]
        baseline = dict(target="x86", workload="scalar", optimization="off", workers=1, capacity=1,
                        sampledPeakThreads=9, peakThreads=serial_ids)
        parallel = dict(target="x86", workload="scalar", optimization="off", workers=4, capacity=4,
                        sampledPeakThreads=14, peakThreads=parallel_ids)
        check_thread_growth([baseline, parallel], binary)  # 原生多 1 个不误报
        self.assertEqual(parallel["ownThreads"], 10)
        self.assertEqual(parallel["ownUpperBound"], 10)
        # 真正多出一个自身线程仍必须失败。
        leaked = parallel | dict(sampledPeakThreads=15, peakThreads=parallel_ids + [own(999)])
        with self.assertRaises(ValueError):
            check_thread_growth([baseline, leaked], binary)


if __name__ == "__main__":
    unittest.main()
