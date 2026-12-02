"""客体包路径和容器截断必须先拒绝，不能在解包时访问宿主目录。"""
import unittest
import sys

from pathlib import Path
import tempfile

from linux_gnu import compiler_inputs, deb_data, driver_and_link_inputs, guest_name
from native_tls import runtime_link_inputs


def member(name, data):
    fields = f'{name:<16}{0:<12}{0:<6}{0:<6}{"100644":<8}{len(data):<10}'.encode('ascii')
    return fields + b'`\n' + data + (b'\n' if len(data) & 1 else b'')


class GnuPackages(unittest.TestCase):
    def test_guest_links_resolve_from_guest_root_and_parent(self):
        self.assertEqual(guest_name('/usr/lib/工具/libc.so.6', ('lib64',)), 'usr/lib/工具/libc.so.6')
        self.assertEqual(guest_name('../lib64/loader', ('usr', 'lib')), 'usr/lib64/loader')
        self.assertEqual(guest_name('./usr/lib/libc.so.6'), 'usr/lib/libc.so.6')

    def test_guest_links_reject_escape_and_host_separators(self):
        for name in ('../../escape', '../escape', '/', '.', 'C:\\Windows\\tool', 'C:/tool', '//host/file', 'lib/\0bad'):
            with self.subTest(name=name), self.assertRaises(ValueError):
                guest_name(name)

    def test_compiler_inputs_ignore_optional_runtimes_and_merged_usr_aliases(self):
        spec = dict(library_root='usr/lib/gcc', files=['start.o', 'end.o'])
        base = 'usr/lib/gcc/guest/42/'
        names = [base + n for n in ('start.o', 'end.o', 'liboptional.so')]
        self.assertEqual(compiler_inputs(names + ['lib/gcc/guest/42/start.o'], spec),
                         {n: base + n for n in spec['files']})

    def test_compiler_inputs_require_one_complete_installation(self):
        spec = dict(library_root='usr/lib/gcc', files=['start.o', 'end.o'])
        first, second = ('usr/lib/gcc/guest/' + n + '/' for n in ('1', '2'))
        for names in ([first + 'start.o'], [first + 'start.o', second + 'end.o'],
                      [first + 'start.o', first + 'end.o', second + 'start.o']):
            with self.subTest(names=names), self.assertRaises(ValueError):
                compiler_inputs(names, spec)

    def test_driver_discovery_does_not_change_direct_linker_contract(self):
        with tempfile.TemporaryDirectory() as temp:
            native = Path(temp).resolve()
            files = {}
            for name in ('libc.so.6', 'Scrt1.o', 'crti.o', 'crtn.o'):
                path = native / name
                path.touch()
                files[str(path)] = 'known'
            record = dict(libraries=str(native), files=files, **driver_and_link_inputs(native, {}))
            self.assertEqual(record['driver']['gcc_toolchain'], str(native / 'usr'))
            self.assertEqual(runtime_link_inputs(record)['startup_objects'],
                             [str(native / n) for n in ('Scrt1.o', 'crti.o', 'crtn.o')])

    def test_ar_extracts_only_unique_data_member_with_odd_padding(self):
        package = b'!<arch>\n' + member('debian-binary', b'2.0\n') + member('control.tar.xz', b'abc') + member('data.tar.xz', b'payload')
        self.assertEqual(deb_data(package), b'payload')

    def test_ar_rejects_truncation_and_duplicate_data(self):
        valid = b'!<arch>\n' + member('data.tar.xz', b'payload')
        entry = member('data.tar.xz', b'payload')
        negative = b'!<arch>\n' + entry[:48] + b'-1        ' + entry[58:]
        for package in (b'', b'!<arch>\n', valid[:-3], valid + member('data.tar.gz', b'other'), negative):
            with self.subTest(package=package), self.assertRaises(ValueError):
                deb_data(package)


if __name__ == '__main__':
    result = unittest.main(exit=False).result
    sys.exit(0 if result.wasSuccessful() and result.testsRun and not result.skipped else 1)
