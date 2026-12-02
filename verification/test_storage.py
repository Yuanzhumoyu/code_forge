"""核验清理路径边界及证据保留；不依赖本机绝对路径。"""

import os
import json
import gzip
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from storage import ARCHIVES, archive_files, cache_paths, clean, digest_file, inventory, native_path, restore_files


class StorageTests(unittest.TestCase):
    def test_archive_failure_preserves_source_and_prior_index_without_staging_leaks(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            first, second = (root / 'target/tmp/finished' / name for name in ('first.bin', 'second.bin'))
            first.parent.mkdir(parents=True)
            first.write_bytes(b'prior accepted evidence')
            archive_files([first], root, apply=True)
            index = root / ARCHIVES / 'index.json'
            accepted_index = index.read_bytes()
            second.write_bytes(b'original failed input')

            def fail_verification(path, compressed=False):
                if compressed:
                    raise MemoryError('independent decompression allocation failure')
                return digest_file(path, compressed)

            with patch('storage.digest_file', side_effect=fail_verification):
                with self.assertRaises(MemoryError):
                    archive_files([second], root, apply=True)
            self.assertEqual(second.read_bytes(), b'original failed input')
            self.assertEqual(index.read_bytes(), accepted_index)
            self.assertEqual(list((root / ARCHIVES).glob('*.tmp')), [])
            self.assertTrue(restore_files([first], root, apply=True)['paths'][0]['restored'])
            self.assertEqual(first.read_bytes(), b'prior accepted evidence')

    def test_archive_keeps_existing_staging_file_on_exclusive_creation_failure(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / 'target/tmp/finished/input.bin'
            source.parent.mkdir(parents=True)
            source.write_bytes(b'input')
            directory = root / ARCHIVES
            directory.mkdir(parents=True)
            digest, _ = digest_file(source)
            staging = directory / (digest + '.gz.tmp')
            staging.write_bytes(b'other writer owns this file')
            with self.assertRaises(FileExistsError):
                archive_files([source], root, apply=True)
            self.assertEqual(staging.read_bytes(), b'other writer owns this file')
            self.assertEqual(source.read_bytes(), b'input')
            self.assertFalse((directory / 'index.json').exists())

    def test_archive_restores_bytes_and_shares_identical_content(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            paths = ["target/tmp/first/image.cpio", "target/tmp/second/image.cpio"]
            content = b"independent evidence\0" * 10000
            for relative in paths:
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(content)
            # 预览不创建归档，不移除原件；实际归档共享压缩内容且保留两个原路径。
            preview = archive_files(paths, root)
            self.assertFalse((root / ARCHIVES).exists())
            self.assertTrue(all(not entry["removed"] for entry in preview["paths"]))
            result = archive_files(paths, root, apply=True)
            self.assertTrue(all(entry["removed"] for entry in result["paths"]))
            self.assertEqual(len(list((root / ARCHIVES).glob("*.gz"))), 1)
            self.assertTrue(all(not (root / relative).exists() for relative in paths))
            restored = restore_files(paths, root, apply=True)
            self.assertTrue(all(entry["restored"] for entry in restored["paths"]))
            self.assertTrue(all((root / relative).read_bytes() == content for relative in paths))
            with self.assertRaises(ValueError):
                restore_files(paths, root, apply=True)

    def test_corrupt_archive_never_removes_source_or_publishes_restore(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            relative = "target/tmp/finished/image.cpio"
            path = root / relative
            path.parent.mkdir(parents=True)
            path.write_bytes(b"original failed input")
            result = archive_files([relative], root, apply=True)
            blob = root / result["paths"][0]["archive"]
            original = blob.read_bytes()
            blob.write_bytes(b"corrupt archive")
            with self.assertRaises(OSError):
                restore_files([relative], root, apply=True)
            self.assertFalse(path.exists())
            self.assertFalse(path.with_name(path.name + ".restoring").exists())
            # 有效 gzip 的内容被换掉时也必须失败，不能只依靠压缩格式检查。
            blob.write_bytes(gzip.compress(b"tampered valid payload"))
            with self.assertRaises(ValueError):
                restore_files([relative], root, apply=True)
            self.assertFalse(path.exists())
            blob.write_bytes(b"corrupt archive")
            path.write_bytes(b"original failed input")
            with self.assertRaises(OSError):
                archive_files([relative], root, apply=True)
            self.assertEqual(path.read_bytes(), b"original failed input")
            blob.write_bytes(original)

    def test_archive_stops_when_original_changes_during_compression(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            relative = "target/tmp/finished/image.cpio"
            source = root / relative
            source.parent.mkdir(parents=True)
            source.write_bytes(b"before")
            reads = 0

            def changing_digest(path, compressed=False):
                nonlocal reads
                if path == source and not compressed:
                    reads += 1
                    if reads == 2:
                        source.write_bytes(b"after")
                return digest_file(path, compressed)

            with patch("storage.digest_file", side_effect=changing_digest):
                with self.assertRaises(ValueError):
                    archive_files([relative], root, apply=True)
            self.assertEqual(source.read_bytes(), b"after")
            self.assertFalse((root / ARCHIVES / "index.json").exists())

    def test_archive_rejects_sources_escape_and_link(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src/lib.rs"
            source.parent.mkdir()
            source.write_bytes(b"source")
            for relative in [source, "target/tmp/../../../src/lib.rs", "target/debug/backend.dll"]:
                with self.assertRaises(ValueError):
                    archive_files([relative], root, apply=True)
            (root / "target/tmp").mkdir(parents=True)
            link = root / "target/tmp/linked"
            try:
                link.symlink_to(source.parent, target_is_directory=True)
            except OSError:
                if os.name != "nt":
                    raise
                import subprocess
                subprocess.run(["cmd", "/c", "mklink", "/J", str(link), str(source.parent)],
                               check=True, capture_output=True)
            try:
                with self.assertRaises(ValueError):
                    archive_files([link / "lib.rs"], root, apply=True)
            finally:
                link.unlink() if link.is_symlink() else os.rmdir(link)
            self.assertEqual(source.read_bytes(), b"source")

    def test_restore_rejects_tampered_destination_and_keeps_existing_temporary(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            relative = "target/tmp/finished/image.cpio"
            path = root / relative
            path.parent.mkdir(parents=True)
            path.write_bytes(b"payload")
            archive_files([relative], root, apply=True)
            temporary_path = path.with_name(path.name + ".restoring")
            temporary_path.write_bytes(b"unrelated file")
            with self.assertRaises(FileExistsError):
                restore_files([relative], root, apply=True)
            self.assertEqual(temporary_path.read_bytes(), b"unrelated file")
            with self.assertRaises(ValueError):
                restore_files(["target/tmp/../../src/lib.rs"], root, apply=True)
            index_path = root / ARCHIVES / "index.json"
            index = json.loads(index_path.read_text(encoding="utf-8"))
            index["files"][relative]["archive"] = "target/evidence/../../src/lib.rs"
            index_path.write_text(json.dumps(index), encoding="utf-8")
            with self.assertRaises(ValueError):
                restore_files([relative], root, apply=True)

    def test_clean_preserves_sources_dependencies_and_evidence(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            keep = ["src/lib.rs", "target/debug/backend.dll", "target/evidence/result.json",
                    "target/cargo-home/registry/cache/package.crate", "target/linux-test-tools/sysroot/std.rlib"]
            for relative in [*keep, "target/build/debug/pkg/cache.bin", "target/debug/incremental/old/cache.bin"]:
                path = root / relative
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b"data")
            preview = clean(root)
            self.assertEqual(len(preview["paths"]), 2)
            self.assertTrue((root / "target/build").exists())
            result = clean(root, apply=True)
            self.assertTrue(all(entry["removed"] for entry in result["paths"]))
            self.assertTrue(all((root / relative).is_file() for relative in keep))

    def test_cache_link_cannot_escape_workspace(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary) / "project"
            outside = Path(temporary) / "outside"
            (root / "target").mkdir(parents=True)
            outside.mkdir()
            try:
                (root / "target/build").symlink_to(outside, target_is_directory=True)
            except OSError:
                if os.name != "nt":
                    raise
                # Windows 未授予符号链接权限时用真实目录 junction 验证同一边界。
                import subprocess
                subprocess.run(["cmd", "/c", "mklink", "/J", str(root / "target/build"), str(outside)],
                               check=True, capture_output=True)
            try:
                with self.assertRaises(ValueError):
                    cache_paths(root)
            finally:
                link = root / "target/build"
                if link.is_symlink():
                    link.unlink()
                else:
                    # junction 作为目录入口移除，不能递归删除其指向的目录。
                    os.rmdir(link)
            self.assertTrue(outside.exists())

    def test_inventory_counts_hardlinked_content_once(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "first").write_bytes(b"payload")
            os.link(root / "first", root / "second")
            result = inventory(root)
            self.assertEqual(result["directories"]["."]["bytes"], 14)
            self.assertEqual(result["directories"]["."]["uniqueBytes"], 7)
            self.assertEqual(result["errors"], [])

    def test_long_cache_paths_are_counted_and_removed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            path = root / "target/build" / ("generated-" + "a" * 90) / ("unit-" + "b" * 90) / ("source-" + "c" * 70)
            # 使用扩展路径创建真实深层目录，覆盖 Windows MAX_PATH 而不依赖宿主安装位置。
            os.makedirs(native_path(path))
            with open(native_path(path / "cache.bin"), "wb") as target:
                target.write(b"deep-cache")
            report = inventory(root)
            self.assertEqual(report["errors"], [])
            self.assertEqual(report["directories"]["."]["bytes"], 10)
            result = clean(root, apply=True)
            self.assertTrue(all(entry["removed"] for entry in result["paths"]))
            self.assertFalse((root / "target/build").exists())


if __name__ == "__main__":
    unittest.main()
