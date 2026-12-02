"""目标编译档位须由 Cargo 产物证明，宿主工具和独立于机器的 triple 路径均有对照。"""
import json
from pathlib import Path
import tempfile
import unittest

from stdlib_artifacts import cargo_delivery


class CargoDeliveryTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        root = Path(folder.name).resolve()
        self.dirs = (root / 'final', root / 'objects')
        self.manifest = root / 'app/Cargo.toml'
        self.target = 'test-unknown-system'

    def unit(self, name, *, opt='2', lane=None, kind='lib', exe=False, fresh=False):
        path = self.dirs[int(not exe)] / (lane or self.target) / 'out' / name
        return dict(reason='compiler-artifact', package_id=name, manifest_path=str(self.manifest),
                    target=dict(kind=[kind], name=name), profile=dict(opt_level=opt, test=False),
                    fresh=fresh, filenames=[str(path)], executable=str(path) if exe else None)

    def app(self):
        return self.unit('application', kind='bin', exe=True)

    def read(self, units, end=True):
        rows = [*units, {'reason': 'build-finished', 'success': True}] if end else units
        log = b'\n'.join(json.dumps(row).encode() for row in rows)
        return cargo_delivery(log, self.manifest, self.target, '2', self.dirs)

    def test_host_and_target_are_classified_by_explicit_cargo_roots(self):
        app = self.app()
        root, units = self.read([self.unit('derive', opt='0', lane='debug', kind='proc-macro'),
                                 self.unit('build-script', opt='0', lane='debug', kind='custom-build'),
                                 self.unit('dependency', fresh=True), app])
        self.assertEqual(root, app)
        self.assertEqual([(u['name'], u['fresh']) for u in units], [('dependency', True), ('application', False)])

    def test_both_cached_and_rebuilt_wrong_level_rejected(self):
        for fresh in [True, False]:
            with self.subTest(fresh=fresh), self.assertRaisesRegex(ValueError, 'dependency.*O1.*O2'):
                self.read([self.unit('dependency', opt='1', fresh=fresh), self.app()])

    def test_root_must_be_declared_manifest_unique_and_delivered(self):
        app = self.app()
        for updates in [dict(manifest_path='other/Cargo.toml'), dict(target={'name':'example','kind':['example']}),
                        dict(executable='other/app')]:
            with self.subTest(updates=updates), self.assertRaises(ValueError):
                self.read([app | updates])
        for units in [[], [app, app], [self.unit('host', lane='debug', exe=True, kind='bin')]]:
            with self.subTest(units=units), self.assertRaises(ValueError):
                self.read(units)

    def test_missing_finish_and_unowned_or_mixed_paths_rejected(self):
        with self.assertRaises(ValueError):
            self.read([self.app()], end=False)
        unit = self.unit('dependency')
        for files in [[], [str(self.dirs[0].parent/'outside'/self.target/'lib')],
                      [*unit['filenames'], str(self.dirs[1]/'debug'/'lib')]]:
            with self.subTest(files=files), self.assertRaises(ValueError):
                self.read([unit | {'filenames': files}, self.app()])

    def test_wrong_root_opt_level_and_test_profile_rejected(self):
        for changes in [{'opt_level': '0'}, {'test': True}]:
            app = self.app()
            app['profile'].update(changes)
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                self.read([app])


if __name__ == '__main__':
    unittest.main()
