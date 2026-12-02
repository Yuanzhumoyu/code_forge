"""远端门禁的原始报告和导出必须一致，而且子进程终态不能与通过声明矛盾。"""
import hashlib
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

from unittest.mock import patch

from ci_gate_archive import archive, main, selection


class GateArchiveTests(unittest.TestCase):
    def delivery(self, status, child, outer, *, omit_exit=False, raw=b'raw gate output\n', reason=''):
        # 夹具只验证归档合同，不声称执行了 Rust 用例或 macOS 负载。
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name).resolve()
        run = root / 'target/gate/123-4'
        run.mkdir(parents=True)
        output = root / 'export'
        output.mkdir()
        log = run / 'probe.log'
        log.write_bytes(raw)
        item = dict(step='probe', status=status, reason=reason, log=str(log))
        if not omit_exit:
            item['exit_code'] = child
        counts = {k: int(k == status) for k in ('passed', 'failed', 'skipped', 'unsupported')}
        report = json.dumps(dict(ok=status == 'passed', steps=[item], **counts)).encode()
        (output / 'gate.json').write_bytes(report)
        (run / 'report.json').write_bytes(report)
        return archive(root, output, ['probe'], set(), outer)

    def test_pass_archives_log_bytes_from_successful_child(self):
        receipt = self.delivery('passed', 0, 0)
        self.assertTrue(receipt['gatePassed'])
        self.assertEqual(receipt['logs']['probe']['sha256'], hashlib.sha256(b'raw gate output\n').hexdigest())

    def test_pass_rejects_nonzero_unknown_or_boolean_child_exit(self):
        for child in (1, None, False, 0.0, '0'):
            with self.subTest(child=repr(child)), self.assertRaises(ValueError):
                self.delivery('passed', child, 0)
        with self.assertRaises(ValueError):
            self.delivery('passed', None, 0, omit_exit=True)

    def test_failed_gates_keep_raw_evidence_regardless_of_child_exit(self):
        # 未启动、非零退出、子进程成功但测量不全，三者都不能变成通过。
        for child in (None, 1, 0):
            with self.subTest(child=child):
                self.assertFalse(self.delivery('failed', child, 1)['gatePassed'])

    def test_unstarted_step_preserves_empty_log_without_credit(self):
        for status in ('unsupported', 'skipped', 'failed'):
            with self.subTest(status=status):
                r = self.delivery(status, None, 1, raw=b'', reason='未启动')
                self.assertFalse(r['gatePassed'])
                self.assertEqual(r['logs']['probe']['bytes'], 0)
                self.assertEqual(r['logs']['probe']['sha256'], hashlib.sha256(b'').hexdigest())

    def test_empty_log_not_a_success_or_evidence_of_a_started_child(self):
        for status, code, outer, reason in [('passed', 0, 0, ''), ('failed', 1, 1, '异常'), ('skipped', None, 1, '')]:
            with self.subTest(status=status), self.assertRaises(ValueError):
                self.delivery(status, code, outer, raw=b'', reason=reason)

    def test_selection_uses_manifest_and_keeps_unsupported_members(self):
        plan = dict(subsets=['audit', 'other'], steps=[dict(id='a', groups=['audit']),
                    dict(id='b', groups=['audit'], platforms=[dict(os='macos')]), dict(id='c', groups=['other'])])
        self.assertEqual(selection(plan, [], 'audit'), (['a', 'b'], ['--subset', 'audit']))
        self.assertEqual(selection(plan, ['c'], None), (['c'], ['--step', 'c']))
        for names, subset in [([], None), (['a'], 'audit'), ([], 'absent'), (['absent'], None), (['a', 'a'], None)]:
            with self.subTest(names=names, subset=subset), self.assertRaises(ValueError):
                selection(plan, names, subset)

    def test_subset_delivery_binds_manifest_and_records_rejections(self):
        # 模拟的仅是 Cargo 子进程；真实归档器必须根据运行前清单检查整组，不能从报告倒推。
        plan = dict(subsets=['audit'], steps=[dict(id=n, groups=['audit']) for n in ('a', 'b')])
        raw = json.dumps(plan).encode()
        for mode in ('pass', 'failed', 'omitted', 'drift'):
            with self.subTest(mode=mode), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp).resolve()
                manifest = root / 'verification/gates.json'
                manifest.parent.mkdir()
                manifest.write_bytes(raw)
                output = root / 'export'
                code = int(mode == 'failed')

                def invoke(cmd, *, cwd, check):
                    self.assertEqual(cwd, root)
                    self.assertFalse(check)
                    self.assertEqual(cmd, ['cargo', 'run', '-p', 'cargo-forge', '--', 'gate', '--manifest',
                                          str(manifest), '--subset', 'audit', '--report', str(output / 'gate.json')])
                    run = root / 'target/gate/123-4'
                    run.mkdir(parents=True)
                    rows = []
                    for name in (['a'] if mode == 'omitted' else ['a', 'b']):
                        log = run / (name + '.log')
                        failed = bool(code and name == 'b')
                        log.write_bytes(b'' if failed else name.encode())
                        rows.append(dict(step=name, status='unsupported' if failed else 'passed',
                                         log=str(log), exit_code=None if failed else 0, reason='未启动' if failed else ''))
                    report = json.dumps(dict(ok=not code, steps=rows, passed=len(rows)-code,
                                             unsupported=code, failed=0, skipped=0)).encode()
                    (run / 'report.json').write_bytes(report)
                    (output / 'gate.json').write_bytes(report)
                    if mode == 'drift':
                        manifest.write_bytes(raw + b'\n')
                    return subprocess.CompletedProcess(cmd, code)

                with patch('ci_gate_archive.subprocess.run', side_effect=invoke):
                    if mode in ('pass', 'failed'):
                        self.assertEqual(main(root, output, [], 'audit'), code)
                    else:
                        with self.assertRaisesRegex(ValueError, '遗漏' if mode == 'omitted' else '已改变'):
                            main(root, output, [], 'audit')
                receipt = json.loads((output / 'delivery.json').read_bytes())
                self.assertEqual(receipt['expectedSteps'], ['a', 'b'])
                self.assertEqual(receipt['manifestSHA256'], hashlib.sha256(raw).hexdigest())
                self.assertEqual(receipt['exitCode'], code)
                self.assertEqual(receipt['archiveComplete'], mode in ('pass', 'failed'))
                if receipt['archiveComplete']:
                    self.assertEqual(receipt['gatePassed'], not code)
                    for name in ('a', 'b'):
                        info = receipt['logs'][name]
                        self.assertEqual(info['sha256'], hashlib.sha256((output / info['file']).read_bytes()).hexdigest())
                else:
                    self.assertTrue(receipt['error'])
                    self.assertNotIn('gatePassed', receipt)
