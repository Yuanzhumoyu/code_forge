"""统计磁盘占用、清理 Cargo 缓存，并归档和恢复已结束验证的大型证据。"""

import argparse
from datetime import datetime, timezone
import gzip
import hashlib
import json
import os
from pathlib import Path
import shutil


ROOT = Path(__file__).resolve().parent.parent
# 只清理明确定义的中间缓存；target 同时保存离线依赖、工具、产物与审计证据。
CACHES = (
    "target/build",
    "target/debug/build",
    "target/debug/incremental",
    "target/release/build",
    "target/release/incremental",
)
ARCHIVES = "target/evidence/archived-files"


def is_link(path):
    return path.is_symlink() or (hasattr(path, "is_junction") and path.is_junction())


def native_path(path):
    # Windows 深层 Cargo 目录可能超过传统 MAX_PATH；扩展路径不改变核对后的归属。
    value = str(path)
    if os.name == "nt" and not value.startswith("\\\\?\\"):
        return "\\\\?\\UNC\\" + value[2:] if value.startswith("\\\\") else "\\\\?\\" + value
    return value


def workspace_path(root, value, area):
    """核对原始路径的每一级；归档与恢复都不得经过链接或越出指定区域。"""
    path = Path(value)
    if ".." in path.parts:
        raise ValueError(f"路径包含上级目录：{path}")
    path = path if path.is_absolute() else root / path
    if not path.is_relative_to(root / area) or path == root / area:
        raise ValueError(f"路径不在 {area} 内：{path}")
    for parent in (path, *path.parents):
        if is_link(parent):
            raise ValueError(f"路径经过链接：{parent}")
        if parent == root:
            break
    return path


def digest_file(path, compressed=False):
    opener = gzip.open if compressed else open
    digest, size = hashlib.sha256(), 0
    with opener(native_path(path), "rb") as source:
        while block := source.read(1024 * 1024):
            digest.update(block)
            size += len(block)
    return digest.hexdigest(), size


def write_json(path, value):
    # 原子替换索引；断电时仍有上一份完整的恢复映射。
    temporary = path.with_name(path.name + ".tmp")
    if is_link(path) or is_link(temporary):
        raise ValueError(f"索引路径经过链接：{path}")
    with open(native_path(temporary), "w", encoding="utf-8") as output:
        json.dump(value, output, ensure_ascii=False, indent=2)
        output.write("\n")
        output.flush()
        os.fsync(output.fileno())
    os.replace(native_path(temporary), native_path(path))


def archive_files(paths, root=ROOT, apply=False):
    """只接受显式指定的临时证据文件，日志和源码目录不会被自动扫描删除。"""
    root = root.resolve()
    sources = [workspace_path(root, value, "target/tmp") for value in paths]
    if not sources or any(not source.is_file() for source in sources):
        raise ValueError("归档需要指定现存的临时证据文件")
    directory = workspace_path(root, ARCHIVES, "target/evidence")
    index_path = workspace_path(root, directory / "index.json", "target/evidence")
    index = json.loads(index_path.read_text(encoding="utf-8")) if index_path.exists() else {"version": 1, "files": {}}
    before = shutil.disk_usage(root).free
    records = []
    for source in dict.fromkeys(sources):
        record = {"path": source.relative_to(root).as_posix(), "bytes": source.stat().st_size, "removed": False}
        if apply:
            digest, size = digest_file(source)
            blob = workspace_path(root, directory / (digest + ".gz"), "target/evidence")
            temporary = workspace_path(root, blob.with_suffix(".gz.tmp"), "target/evidence")
            os.makedirs(native_path(directory), exist_ok=True)
            if not blob.exists():
                # 相同内容只保存一份 gzip，不将活动文件改成可能被连带修改的硬链接。
                # 只清理本次创建的暂存件；压缩、核验或内存分配失败均保留原件和已持久化索引。
                # 排他创建避免覆盖另一轮归档的暂存件，失败后也不删除调用前已存在的文件。
                created = False
                try:
                    with open(native_path(source), "rb") as input_file, open(native_path(temporary), "xb") as output_file:
                        created = True
                        with gzip.GzipFile(filename="", mode="wb", fileobj=output_file, mtime=0) as compressed:
                            shutil.copyfileobj(input_file, compressed, 1024 * 1024)
                        output_file.flush()
                        os.fsync(output_file.fileno())
                    if digest_file(temporary, compressed=True) != (digest, size):
                        raise ValueError(f"归档内容核验失败：{source}")
                    os.replace(native_path(temporary), native_path(blob))
                finally:
                    if created and temporary.exists():
                        os.unlink(native_path(temporary))
            elif digest_file(blob, compressed=True) != (digest, size):
                raise ValueError(f"已有归档内容不匹配：{blob}")
            # 再读原件，发现并发写入就停止；索引先持久化，再释放原件。
            if digest_file(source) != (digest, size):
                raise ValueError(f"归档期间原件发生变化：{source}")
            record.update(sha256=digest, bytes=size, archive=blob.relative_to(root).as_posix(),
                          archiveBytes=blob.stat().st_size, mode=source.stat().st_mode,
                          mtimeNs=source.stat().st_mtime_ns, verified=True)
            index["files"][record["path"]] = record.copy()
            write_json(index_path, index)
            os.unlink(native_path(source))
            record["removed"] = True
            index["files"][record["path"]] = record.copy()
            write_json(index_path, index)
        records.append(record)
    return {"root": str(root), "apply": apply, "paths": records,
            "index": index_path.relative_to(root).as_posix(), "diskFreeBytesBefore": before,
            "diskFreeBytesAfter": shutil.disk_usage(root).free}


def restore_files(paths, root=ROOT, apply=False):
    """按索引恢复到原路径；完整解压核验后才发布文件，已有文件不会被覆盖。"""
    root = root.resolve()
    destinations = [workspace_path(root, value, "target/tmp") for value in paths]
    if not destinations:
        raise ValueError("恢复需要指定原始证据路径")
    index_path = workspace_path(root, f"{ARCHIVES}/index.json", "target/evidence")
    index = json.loads(index_path.read_text(encoding="utf-8"))
    records = []
    for destination in dict.fromkeys(destinations):
        relative = destination.relative_to(root).as_posix()
        entry = index["files"][relative]
        blob = workspace_path(root, entry["archive"], "target/evidence")
        if destination.exists():
            raise ValueError(f"恢复路径已存在：{destination}")
        temporary = workspace_path(root, destination.with_name(destination.name + ".restoring"), "target/tmp")
        record = {"path": relative, "restored": False}
        if apply:
            os.makedirs(native_path(destination.parent), exist_ok=True)
            created = False
            try:
                with open(native_path(temporary), "xb") as output:
                    created = True
                    with gzip.open(native_path(blob), "rb") as source:
                        shutil.copyfileobj(source, output, 1024 * 1024)
                if digest_file(temporary) != (entry["sha256"], entry["bytes"]):
                    raise ValueError(f"恢复内容核验失败：{relative}")
                os.chmod(native_path(temporary), entry["mode"])
                os.utime(native_path(temporary), ns=(entry["mtimeNs"], entry["mtimeNs"]))
                # 硬链接发布是原子的且不覆盖目标；随后移除临时入口，原归档继续保留。
                os.link(native_path(temporary), native_path(destination))
                record["restored"] = True
            finally:
                if created and temporary.exists():
                    os.unlink(native_path(temporary))
        records.append(record)
    return {"root": str(root), "apply": apply, "paths": records}


def inventory(root=ROOT):
    root = root.resolve()
    directories, identities, errors = {}, set(), []

    def visit(path):
        size = files = unique = 0
        try:
            with os.scandir(native_path(path)) as entries:
                for entry in entries:
                    child = path / entry.name
                    try:
                        # scandir 已缓存目录项属性，避免对每个普通文件额外发起链接查询。
                        if entry.is_symlink() or (hasattr(entry, "is_junction") and entry.is_junction()):
                            continue
                        if entry.is_dir(follow_symlinks=False):
                            child_size, child_files, child_unique = visit(child)
                            size += child_size
                            files += child_files
                            unique += child_unique
                        elif entry.is_file(follow_symlinks=False):
                            # Windows DirEntry.stat 可能不填文件身份；os.stat 用于硬链接去重。
                            stat = os.stat(native_path(child), follow_symlinks=False)
                            size += stat.st_size
                            files += 1
                            key = (stat.st_dev, stat.st_ino)
                            if not stat.st_ino or key not in identities:
                                unique += stat.st_size
                                identities.add(key)
                    except OSError as error:
                        errors.append({"path": str(child), "error": str(error)})
        except OSError as error:
            errors.append({"path": str(path), "error": str(error)})
        relative = path.relative_to(root).as_posix()
        directories[relative] = {"bytes": size, "files": files, "uniqueBytes": unique}
        return size, files, unique

    visit(root)
    disk = shutil.disk_usage(root)
    return {
        "root": str(root),
        "timestamp": datetime.now(timezone.utc).isoformat(),
        "directories": directories,
        "diskFreeBytes": disk.free,
        # uniqueBytes 是硬链接去重后的文件长度；磁盘实际释放量由可用空间变化观测。
        "errors": errors,
    }


def cache_paths(root=ROOT):
    root = root.resolve()
    paths = []
    for relative in CACHES:
        path = root / relative
        # 核对每一级目录，避免链接或 junction 将递归删除引向仓库以外。
        if any(is_link(parent) for parent in (path, *path.parents) if parent != root):
            raise ValueError(f"缓存路径经过链接：{path}")
        resolved = path.resolve()
        if not resolved.is_relative_to(root) or resolved == root:
            raise ValueError(f"缓存路径超出项目：{path}")
        if resolved.is_dir():
            paths.append(resolved)
    return paths


def clean(root=ROOT, apply=False):
    root = root.resolve()
    paths = cache_paths(root)
    before = shutil.disk_usage(root).free
    records = []
    for path in paths:
        record = {"path": str(path), "removed": False}
        if apply:
            # 不终止 IDE 或编译进程。占用中的文件应报错，不能声称清理成功。
            try:
                shutil.rmtree(native_path(path))
                record["removed"] = True
            except OSError as error:
                record["error"] = str(error)
        records.append(record)
    return {
        "root": str(root), "apply": apply, "paths": records,
        "diskFreeBytesBefore": before,
        "diskFreeBytesAfter": shutil.disk_usage(root).free,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=["report", "clean", "archive", "restore"])
    parser.add_argument("--path", action="append", default=[], help="归档或恢复的原文件路径，可重复传入")
    parser.add_argument("--report", type=Path, help="完整 JSON 报告保存路径")
    parser.add_argument("--depth", type=int, default=2, help="终端显示的目录层数")
    parser.add_argument("--limit", type=int, default=30, help="终端最多显示的目录数，0 显示全部；JSON 始终完整")
    parser.add_argument("--apply", action="store_true", help="执行清理、归档或恢复；默认仅预览")
    args = parser.parse_args()
    if args.command == "report" and args.apply:
        parser.error("report 不接受 --apply")
    if args.command in ("archive", "restore") and not args.path:
        parser.error("归档和恢复必须用 --path 显式指定文件")
    if args.command in ("report", "clean") and args.path:
        parser.error("--path 只用于归档和恢复")
    if args.depth < 0 or args.limit < 0:
        parser.error("--depth 和 --limit 不能为负数")
    if args.command == "report":
        report = inventory()
    elif args.command == "clean":
        report = clean(apply=args.apply)
    elif args.command == "archive":
        report = archive_files(args.path, apply=args.apply)
    else:
        report = restore_files(args.path, apply=args.apply)
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    if args.command == "report":
        rows = [(path, entry) for path, entry in report["directories"].items()
                if path == "." or len(Path(path).parts) <= args.depth]
        rows.sort(key=lambda item: item[1]["bytes"], reverse=True)
        # 测试会产生大量空目录；终端优先展示大目录，完整细节仍保留在 JSON 中。
        visible = rows[:args.limit] if args.limit else rows
        for path, entry in visible:
            print(f"{entry['bytes'] / 2**30:8.3f} GiB  {entry['files']:8} files  {path}")
        if len(visible) < len(rows):
            print(f"另有 {len(rows) - len(visible)} 个目录；用 --limit 0 显示全部或查看 JSON 报告。")
        # 硬链接让多个原路径共享同一文件；目录长度之和不等于实际占用。
        total = report["directories"]["."]
        print(f"文件长度合计：{total['bytes'] / 2**30:.3f} GiB；硬链接去重：{total['uniqueBytes'] / 2**30:.3f} GiB")
        print(f"磁盘可用：{report['diskFreeBytes'] / 2**30:.3f} GiB；统计错误：{len(report['errors'])}")
        if report["errors"]:
            raise SystemExit(1)
    else:
        print(json.dumps(report, ensure_ascii=False, indent=2))
        if any("error" in entry for entry in report["paths"]):
            raise SystemExit(1)


if __name__ == "__main__":
    main()
