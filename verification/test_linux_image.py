"""独立核对客体路径归属、显式动态依赖和newc实际载荷。"""
import gzip
import hashlib
from pathlib import Path
import tempfile
import unittest

from elf import ElfError
from linux_image import LinuxImage, archive
from test_elf import image


def entries(data):
    """独立消费newc固定十三字段，不复用归档器的偏移或填充计算。"""
    data = gzip.decompress(data)
    result, cursor = {}, 0
    while True:
        start = cursor
        header = data[start:start + 110]
        if len(header) != 110 or header[:6] != b'070701':
            raise ValueError('newc头部损坏')
        fields = [int(header[index:index + 8], 16) for index in range(6, 110, 8)]
        cursor += 110
        name = data[cursor:cursor + fields[11]]
        if not name.endswith(b'\0'):
            raise ValueError('newc名称未结束')
        name = name[:-1].decode()
        cursor += fields[11]
        while cursor % 4:
            if data[cursor] != 0:
                raise ValueError('newc名称填充无效')
            cursor += 1
        payload = data[cursor:cursor + fields[6]]
        cursor += fields[6]
        while cursor % 4:
            if data[cursor] != 0:
                raise ValueError('newc载荷填充无效')
            cursor += 1
        if name in result or len(payload) != fields[6]:
            raise ValueError('newc载荷重复或截断')
        result[name] = (fields[1], payload)
        if name == 'TRAILER!!!':
            if cursor != len(data):
                raise ValueError('newc结束后存在未知内容')
            return result


class LinuxImageTests(unittest.TestCase):
    def test_plain_program_arguments_survive_the_actual_archive(self):
        guest = LinuxImage()
        guest.add_program('program', self.static, ('with space', '', '中文'))
        guest.finish(self.static)
        path = self.directory / 'program.cpio.gz'
        guest.write_archive(path)
        self.assertEqual(entries(path.read_bytes())['tests.tsv'][1],
                         'program\t/tests/program\twith space\t\t中文\n'.encode())
        for arguments in [('bad\targument',), ('bad\nargument',), ('bad\0argument',), 'single string']:
            with self.subTest(arguments=arguments), self.assertRaises(ElfError):
                LinuxImage().add_program('program', self.static, arguments)

    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.static = self.file('static', image())
        self.input = self.file('input', b'\0fixture\xff')

    def file(self, name, data):
        path = self.directory / name
        path.write_bytes(data)
        return path

    def test_static_compatibility_manifest_and_hashes_survive_archiving(self):
        guest = LinuxImage()
        compat = self.file('compat', image(32))
        guest.add_test('compat32', compat)
        guest.add_input('fixtures/中文.bin', self.input)
        self.assertEqual(guest.finish(self.static)['bits'], 64)
        archive_path = self.directory / 'image.cpio'
        guest.write_archive(archive_path)
        actual = entries(archive_path.read_bytes())
        self.assertEqual(actual['tests/compat32'], (0o100755, compat.read_bytes()))
        self.assertEqual(actual['fixtures/中文.bin'], (0o100644, self.input.read_bytes()))
        self.assertEqual(actual['init'], (0o100755, self.static.read_bytes()))
        self.assertEqual(actual['tmp'], (0o041777, b''))
        self.assertEqual(actual['tests.tsv'][1],
                         b'compat32\t/tests/compat32\t--test-threads=1\t--format=json\t-Zunstable-options\t--show-output\t--report-time\n')
        for record in guest.inputs:
            self.assertEqual(record['sha256'], hashlib.sha256(Path(record['path']).read_bytes()).hexdigest())

    def test_dynamic_closure_requires_runtime_declarations(self):
        dynamic = self.file('dynamic', image(needed=['libc.so'], interpreter='/lib/loader'))
        guest = LinuxImage()
        guest.add_test('dynamic', dynamic)
        guest.add_input('lib/libc.so', self.static)
        guest.add_runtime('lib/loader', self.static)
        with self.assertRaisesRegex(ElfError, '缺少动态运行库'):
            guest.validate()
        complete = LinuxImage()
        complete.add_test('dynamic', dynamic)
        complete.add_runtime('lib/loader', self.static)
        complete.add_runtime('lib/libc.so', self.static)
        complete.finish(self.static)
        path = self.directory / 'dynamic.cpio'
        complete.write_archive(path)
        self.assertEqual(entries(path.read_bytes())['lib/loader'][0], 0o100755)

    def test_guest_system_paths_cannot_be_replaced_or_hidden_by_mounts(self):
        for path in ('init', 'tests.tsv', 'test-environment.tsv', 'test-environment.tsv/nested',
                     'init/nested', 'tests.tsv/nested', 'TRAILER!!!',
                     'TRAILER!!!/nested', 'tests', 'dev', 'dev/data', 'proc/data',
                     'sys/data', 'tmp/data', '../file', '/file', 'a/../file', 'a//file'):
            with self.subTest(path=path), self.assertRaises(ElfError):
                LinuxImage().add_input(path, self.input)

    def test_compressed_archive_is_deterministic_and_detects_payload_corruption(self):
        files = {'中文/payload': (0o100644, b'forge-data\0' * 8192)}
        first = self.directory / 'first.cpio.gz'
        second = self.directory / 'different-name.cpio.gz'
        archive(files, first)
        archive(files, second)
        compressed = first.read_bytes()
        self.assertEqual(compressed, second.read_bytes())
        self.assertLess(len(compressed), len(files['中文/payload'][1]) // 10)
        self.assertEqual(entries(compressed)['中文/payload'], files['中文/payload'])
        # 截断和CRC损坏必须由独立gzip消费拒绝，不能只检查压缩文件头就报告有效。
        broken_crc = bytearray(compressed)
        broken_crc[-8] ^= 1
        for damaged in [compressed[:-1], bytes(broken_crc)]:
            with self.subTest(size=len(damaged)), self.assertRaises((EOFError, gzip.BadGzipFile)):
                entries(damaged)

    def test_file_and_directory_collisions_fail_in_either_order(self):
        for paths in (('plugins', 'plugins/sample.so'), ('plugins/sample.so', 'plugins'), ('a', 'a')):
            guest = LinuxImage()
            guest.add_input(paths[0], self.input)
            with self.subTest(paths=paths), self.assertRaises(ElfError):
                guest.add_input(paths[1], self.input)
        guest = LinuxImage()
        guest.add_test('sample', self.static)
        with self.assertRaises(ElfError):
            guest.add_input('tests/sample', self.input)
        with self.assertRaises(ElfError):
            guest.add_runtime('tests/sample', self.static)

    def test_init_must_be_static_and_finished_image_is_immutable(self):
        guest = LinuxImage()
        guest.add_test('sample', self.static)
        with self.assertRaises(ElfError):
            guest.finish(self.file('dynamic-init', image(needed=['libc.so'])))
        with self.assertRaises(ElfError):
            guest.write_archive(self.directory / 'early.cpio')
        guest.finish(self.static)
        for action in (lambda: guest.finish(self.static), lambda: guest.add_test('other', self.static),
                       lambda: guest.add_input('other', self.input),
                       lambda: guest.add_runtime('lib/other.so', self.static),
                       lambda: guest.add_environment('FORGE_CONFIG', 'other')):
            with self.assertRaises(ElfError):
                action()

    def test_explicit_environment_survives_the_actual_archive(self):
        guest = LinuxImage()
        guest.add_test('sample', self.static)
        guest.add_environment('FORGE_PLUGIN_LIFETIME_FIXTURE', '/plugins/中文.so')
        guest.add_environment('EMPTY', '')
        guest.add_environment('OPTIONS', 'mode=a=b; value="literal"')
        guest.finish(self.static)
        path = self.directory / 'environment.cpio'
        guest.write_archive(path)
        payload = entries(path.read_bytes())['test-environment.tsv']
        self.assertEqual(payload, (0o100644, (
            'EMPTY\t\nFORGE_PLUGIN_LIFETIME_FIXTURE\t/plugins/中文.so\n'
            'OPTIONS\tmode=a=b; value="literal"\n').encode()))

    def test_environment_rejects_ambiguous_records_and_runtime_overrides(self):
        guest = LinuxImage()
        guest.add_environment('MODE', 'first')
        for name, value in [('MODE', 'duplicate'), ('', 'empty name'), ('1NAME', ''),
                            ('KEY=OTHER', 'value'), ('LD_LIBRARY_PATH', '/other'),
                            ('VALUE', 'a\0b'), ('VALUE', 'a\nb'), ('VALUE', 'a\rb'),
                            ('VALUE', 'a\tb')]:
            with self.subTest(name=name, value=value), self.assertRaises(ElfError):
                guest.add_environment(name, value)

    def test_raw_archive_refuses_path_collisions_and_overwriting(self):
        for files in ({'dev': (0o100644, b'')}, {'TRAILER!!!': (0o100644, b'')},
                      {'a': (0o100644, b'x'), 'a/b': (0o100644, b'y')},
                      {'a/b': (0o100644, b'x'), 'a': (0o100644, b'y')}):
            with self.subTest(files=files), self.assertRaises(ElfError):
                archive(files, self.directory / 'rejected.cpio')
        path = self.file('existing.cpio', b'existing')
        with self.assertRaises(FileExistsError):
            archive({'data': (0o100644, b'new')}, path)
        self.assertEqual(path.read_bytes(), b'existing')

    def test_linux_path_limits_count_encoded_bytes_and_the_terminator(self):
        maximum = '/'.join(['a' * 255] * 16)
        self.assertEqual(len(maximum.encode()) + 1, 4096)
        guest = LinuxImage()
        guest.add_test('sample', self.static)
        guest.add_input(maximum, self.input)
        guest.add_input('中文/' + '汉' * 85, self.input)
        guest.finish(self.static)
        path = self.directory / 'maximum.cpio'
        guest.write_archive(path)
        actual = entries(path.read_bytes())
        self.assertEqual(actual[maximum][1], self.input.read_bytes())
        self.assertEqual(actual['中文/' + '汉' * 85][1], self.input.read_bytes())
        # 各分量都符合NAME_MAX，但路径连同NUL超过PATH_MAX。
        too_long = '/'.join(['a' * 255] * 15 + ['b' * 253, 'cc'])
        self.assertEqual(len(too_long.encode()), 4096)
        for name in (too_long, 'a' * 256, '汉' * 86):
            with self.subTest(name_bytes=len(name.encode())):
                with self.assertRaises(ElfError):
                    LinuxImage().add_input(name, self.input)
                with self.assertRaises(ElfError):
                    archive({name: (0o100644, b'')}, self.directory / 'rejected-limit.cpio')

    def test_resource_limits_are_explicit_and_survive_the_actual_archive(self):
        guest = LinuxImage()
        guest.add_test('sample', self.static)
        guest.set_resource_limits(memory_bytes=256 * 1024**2, tasks=16)
        guest.finish(self.static)
        path = self.directory / 'limited.cpio'
        guest.write_archive(path)
        actual = entries(path.read_bytes())
        self.assertEqual(actual['test-resource-limits.tsv'],
                         (0o100644, b'memory_bytes\t268435456\ntasks\t16\n'))
        with self.assertRaises(ElfError):
            guest.set_resource_limits(tasks=2)

    def test_invalid_limits_do_not_leave_a_partial_policy_or_override_reserved_input(self):
        for value in [0, -1, True, '16', 2**64 - 1, 2**64]:
            guest = LinuxImage()
            with self.subTest(value=value), self.assertRaises(ElfError):
                guest.set_resource_limits(memory_bytes=1024, tasks=value)
            self.assertEqual(guest.resource_limits, {})
        for path in ['test-resource-limits.tsv', 'test-resource-limits.tsv/nested']:
            with self.assertRaises(ElfError):
                LinuxImage().add_input(path, self.input)


if __name__ == '__main__':
    unittest.main()
