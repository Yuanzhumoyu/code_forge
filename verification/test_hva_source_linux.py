"""独立检查源 IR 的两阶段交付：编译事件不能顶替进入客体、执行及退出。"""
import json
import unittest

from elf import ElfError
from hva_source_linux import EXPORT, expected_cases, object_dirs, results


class SourceHvaTests(unittest.TestCase):
    def test_export_needs_every_distinct_pair_and_compiled_event(self):
        names = list(expected_cases())
        self.assertEqual(len(set(names)), 60)
        stdout = ''.join(f'FORGE-HVA-OBJECTS\t{n}\tobjects/{n}\n' for n in names)
        cases = [dict(name=n, outcome=dict(status='compiled')) for n in names]

        def event(rows):
            return 'FORGE-TEST-EVENT ' + json.dumps(dict(matrix=EXPORT, cases=rows))

        self.assertEqual(set(object_dirs(stdout, event(cases))), set(names))
        for output, err in [(stdout, ''), (stdout, event(cases[:-1])), (stdout, event(cases)+'\n'+event(cases)),
                            (stdout.replace('objects/'+names[0], 'objects/'+names[1]), event(cases)),
                            (stdout+stdout.splitlines()[0], event(cases)),
                            (stdout, event(cases).replace('compiled', 'executed'))]:
            with self.subTest(err=err[:70]), self.assertRaises(ElfError):
                object_dirs(output, err)

    def test_inner_result_not_qemu_exit_decides_each_case(self):
        start = 'FORGE_LINUX_TEST_KERNEL=6.1 MACHINE=arm\n'

        def record(name, code, data):
            return (f'FORGE_LINUX_TEST_OUTPUT={name} STREAM=stdout OFFSET=0 HEX={data.hex()}\n'
                    f'FORGE_LINUX_TEST_EXIT={name} CODE={code} STDOUT_BYTES={len(data)} STDERR_BYTES=0\n')

        a = record('a', 0, b'BEGIN\nHVA 1\n')
        b = record('b', 17, b'BEGIN\nHVA 3\n')
        _, rows = results(start+a+b, 'arm', ['a', 'b'])
        self.assertTrue(rows['a']['passed'])
        self.assertFalse(rows['b']['passed'])
        for code, data in [(0, b'BEGIN\n'), (17, b'BEGIN\nHVA 1\n'), (0, b'BEGIN\nHVA 3\n')]:
            self.assertFalse(results(start+record('a', code, data), 'arm', ['a'])[1]['a']['passed'])
        for text in [start+b+a, start+a, start+start+a+b, start.replace('arm', 'other')+a+b]:
            with self.assertRaises(ElfError):
                results(text, 'arm', ['a', 'b'])
