"""按官方摘要准备 GNU 标准库和 Debian 客体运行库，不安装到用户工具链或宿主系统。"""
import argparse
from datetime import datetime, timezone
import hashlib
import io
import json
import lzma
import os
from pathlib import Path, PurePosixPath
import shutil
import tarfile
import tomllib
import urllib.request

from toolchain import capture, check_identity, read_identity

ROOT = Path(__file__).resolve().parent.parent


def digest(path):
    with path.open('rb') as source:
        return hashlib.file_digest(source, 'sha256').hexdigest()


def guest_name(value, parent=()):
    """包内链接按客体根解析；绝对客体链接不能成为 Windows 的宿主绝对路径。"""
    if '\\' in value or '\0' in value or ':' in value or value.startswith('//'):
        raise ValueError('包内路径含宿主分隔符或NUL')
    parts = [] if value.startswith('/') else list(parent)
    for part in PurePosixPath(value).parts:
        if part in ('/', '.'):
            continue
        if part == '..':
            if not parts:
                raise ValueError('包内链接越过客体根')
            parts.pop()
        else:
            parts.append(part)
    if not parts:
        raise ValueError('包内文件名为空')
    return '/'.join(parts)


def deb_data(data):
    """Debian 二进制包是 ar 容器；只读取 data 成员，不执行维护脚本。"""
    if not data.startswith(b'!<arch>\n'):
        raise ValueError('Debian包不是ar容器')
    offset = 8
    payloads = []
    while offset < len(data):
        header = data[offset:offset + 60]
        if len(header) != 60 or header[-2:] != b'`\n':
            raise ValueError('Debian包成员头截断')
        size = int(header[48:58])
        if size < 0:
            raise ValueError('Debian包成员长度为负数')
        name = header[:16].decode('ascii').strip().removesuffix('/')
        offset += 60
        end = offset + size
        if end > len(data):
            raise ValueError('Debian包成员截断')
        if name.startswith('data.tar.'):
            payloads.append(data[offset:end])
        offset = end + (size & 1)
    if len(payloads) != 1:
        raise ValueError('Debian包缺少唯一data归档')
    return payloads[0]


def fetch(output, records, url, name, expected=None, cache=None):
    destination = output / name
    previous = None
    if cache is not None and (cache / 'retrieval.json').is_file():
        matches = [item for item in json.loads((cache / 'retrieval.json').read_text())
                   if item['url'] == url and Path(item['file']).name == name]
        if len(matches) == 1:
            candidate = cache / name
            if candidate.is_file() and digest(candidate) == matches[0]['sha256']:
                previous = candidate
    if previous is not None:
        os.link(previous, destination)
    else:
        with urllib.request.urlopen(url, timeout=60) as source, destination.open('xb') as target:
            shutil.copyfileobj(source, target)
    actual = digest(destination)
    if expected is not None and actual != expected:
        raise ValueError(f'官方摘要不符：{url}: {actual} != {expected}')
    records.append(dict(url=url, file=str(destination), bytes=destination.stat().st_size, sha256=actual,
                        expectedSHA256=expected, reusedFrom=str(previous) if previous else None))
    (output / 'retrieval.json').write_text(json.dumps(records, indent=2), encoding='utf-8')
    print(f'FETCH {name} {destination.stat().st_size}', flush=True)
    return destination


def compiler_inputs(names, spec):
    """从同一 GCC 安装目录选取声明的驱动输入；不沿 merged-usr 别名二次计数。"""
    root = PurePosixPath(spec['library_root'])
    required = set(spec['files'])
    if not required or len(required) != len(spec['files']) or any(PurePosixPath(n).name != n for n in required):
        raise ValueError('GNU编译工具清单必须声明互异文件名')
    found = {}
    for name in names:
        path = PurePosixPath(name)
        if path.is_relative_to(root) and path.name in required:
            if path.name in found:
                raise ValueError(f'GNU编译工具包含重复输入：{path.name}')
            found[path.name] = name
    if set(found) != required or len({PurePosixPath(n).parent for n in found.values()}) != 1:
        raise ValueError(f'GNU编译工具输入缺失或来自不同目录：{found}')
    return found


def driver_and_link_inputs(native, files):
    # Clang 驱动的 GCC 搜索根与直接交给 ld 的链接契约分开；TLS 消费者严格校验后者。
    return dict(driver=dict(gcc_toolchain=str(native / 'usr'), files=files),
                link=dict(shared_libraries=['libc.so.6'], startup_objects=['Scrt1.o', 'crti.o', 'crtn.o'],
                          rustc_arguments=[]))


def merged_usr_aliases(native):
    """宿主无需支持符号链接；客体merged-usr名字复用相同文件身份。"""
    for directory in ('lib', 'lib64'):
        source = native / 'usr' / directory
        if source.exists():
            for path in source.rglob('*'):
                if path.is_file():
                    alias = native / directory / path.relative_to(source)
                    if not alias.exists():
                        alias.parent.mkdir(parents=True, exist_ok=True)
                        os.link(path, alias)
                    elif digest(alias) != digest(path):
                        raise ValueError(f'merged-usr路径内容冲突：{alias}')


def prepare(args):
    configuration = tomllib.loads(args.profiles.read_text(encoding='utf-8'))
    profiles = [item for item in configuration['targets'] if item['triple'] == args.target]
    if len(profiles) != 1:
        raise ValueError('目标必须对应唯一GNU系统夹具')
    profile = profiles[0]
    rustc = str(args.rustc)
    compiler = capture(rustc, '-vV')
    check_identity(compiler, read_identity())
    installed = Path(capture(rustc, '--print', 'sysroot'))
    manifest_path = installed / 'lib/rustlib/multirust-channel-manifest.toml'
    manifest = tomllib.loads(manifest_path.read_text(encoding='utf-8'))
    component = manifest['pkg']['rust-std']['target'][args.target]
    if not component['available']:
        raise ValueError('固定渠道没有该目标标准库')
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    records, files, links = [], {}, {}
    def download(url, name, expected=None):
        return fetch(output, records, url, name, expected, args.cache)
    archive = download(component['xz_url'], 'rust-std.tar.xz', component['xz_hash'])
    sysroot = output / 'sysroot'
    with tarfile.open(archive, 'r:xz') as package:
        for member in package:
            parts = PurePosixPath(member.name).parts
            if not member.isfile() or '..' in parts:
                continue
            for index in range(len(parts) - 2):
                if parts[index:index + 3] != ('lib', 'rustlib', args.target):
                    continue
                path = sysroot.joinpath(*parts[index:]).resolve()
                if not path.is_relative_to(sysroot):
                    raise ValueError('标准库成员越过输出目录')
                path.parent.mkdir(parents=True, exist_ok=True)
                with package.extractfile(member) as source, path.open('xb') as target:
                    shutil.copyfileobj(source, target)
                files[str(path)] = digest(path)
                break
    if not files:
        raise ValueError('标准库归档没有目标文件')
    repository = configuration['repository'].rstrip('/')
    suite = configuration['suite']
    release = download(f'{repository}/dists/{suite}/Release', 'Release')
    index_name = f'main/binary-{profile["debian_architecture"]}/Packages.xz'
    in_hashes, expected = False, None
    for line in release.read_text().splitlines():
        if line == 'SHA256:':
            in_hashes = True
        elif in_hashes and not line.startswith(' '):
            in_hashes = False
        elif in_hashes:
            fields = line.split()
            if len(fields) == 3 and fields[2] == index_name:
                expected = fields[0]
    if expected is None:
        raise ValueError('Release没有指定架构的SHA256索引')
    # by-hash固定索引身份，避免滚动仓库更新把Release与Packages混在一起。
    index = download(f'{repository}/dists/{suite}/main/binary-{profile["debian_architecture"]}/by-hash/SHA256/{expected}', 'Packages.xz', expected)
    compiler_spec = configuration['compiler']
    packages = [*configuration['packages'], compiler_spec['package']]
    selected = []
    with lzma.open(index, 'rt', encoding='utf-8') as source:
        fields = {}
        for line in source:
            if line == '\n':
                if fields.get('Package') in packages:
                    selected.append(fields)
                fields = {}
            elif not line[0].isspace() and ': ' in line:
                key, value = line.rstrip('\n').split(': ', 1)
                fields[key] = value
    if len(selected) != len(packages) or {item['Package'] for item in selected} != set(packages):
        raise ValueError('运行库包缺失或重复')
    native = output / 'native'
    for metadata in selected:
        package = download(repository + '/' + metadata['Filename'], metadata['Package'] + '.deb', metadata['SHA256'])
        with tarfile.open(fileobj=io.BytesIO(deb_data(package.read_bytes())), mode='r:*') as bundle:
            allowed = None
            if metadata['Package'] == compiler_spec['package']:
                compiler_files = compiler_inputs((guest_name(m.name) for m in bundle.getmembers()
                                                  if m.isfile() or m.issym() or m.islnk()), compiler_spec)
                allowed = set(compiler_files.values())
            for member in bundle:
                if not (member.isfile() or member.issym() or member.islnk()):
                    continue
                name = guest_name(member.name)
                # Clang 编译生态中的 C 依赖时需要目标 libc 头，不能使用宿主头文件。
                if allowed is not None and name not in allowed:
                    continue
                if not name.startswith(('lib/', 'lib64/', 'usr/lib/', 'usr/lib64/', 'usr/include/')):
                    continue
                if member.issym() or member.islnk():
                    links[name] = guest_name(member.linkname, () if member.islnk() else PurePosixPath(name).parent.parts)
                elif member.isfile():
                    path = native.joinpath(*PurePosixPath(name).parts).resolve()
                    if not path.is_relative_to(native):
                        raise ValueError('运行库成员越过输出目录')
                    path.parent.mkdir(parents=True, exist_ok=True)
                    with bundle.extractfile(member) as source, path.open('xb') as target:
                        shutil.copyfileobj(source, target)
    # merged-usr目录别名和包内链接只生成普通文件硬链接，不创建指向宿主的符号链接。
    merged_usr_aliases(native)
    while links:
        remaining = {}
        for name, target in links.items():
            source, destination = native / target, native / name
            if not source.is_file():
                remaining[name] = target
                continue
            destination.parent.mkdir(parents=True, exist_ok=True)
            if not destination.exists():
                os.link(source, destination)
            elif digest(destination) != digest(source):
                raise ValueError(f'包内链接与已有文件冲突：{name}')
        if len(remaining) == len(links):
            raise ValueError(f'运行库链接缺失或成环：{remaining}')
        links = remaining
    merged_usr_aliases(native)
    libraries = native / profile['library_directory']
    # gcc运行包只交付SONAME；供编译器的无版本链接名复用同一已核验文件。
    os.link(libraries / 'libgcc_s.so.1', libraries / 'libgcc_s.so')
    runtime = {profile['loader']: str(native / profile['loader'])}
    if not (native / profile['loader']).is_file():
        raise ValueError('运行库缺少配置的客体加载器')
    for path in libraries.iterdir():
        if path.is_file() and '.so' in path.name:
            with path.open('rb') as source:
                if source.read(4) == b'\x7fELF':
                    runtime['lib/' + path.name] = str(path)
    for path in native.rglob('*'):
        if path.is_file():
            files[str(path)] = digest(path)
    record = dict(target=args.target, captured=datetime.now(timezone.utc).isoformat(), compiler=compiler,
                  manifest=str(manifest_path), manifestSHA256=digest(manifest_path), profile=profile,
                  sysroot=str(sysroot), native=str(native), libraries=str(libraries), runtime=runtime,
                  **driver_and_link_inputs(native, compiler_files),
                  packages=[{key: item[key] for key in ('Package', 'Version', 'Architecture', 'Filename', 'SHA256')} for item in selected],
                  files=files, retrieval=records)
    (output / 'config.json').write_text(json.dumps(record, indent=2), encoding='utf-8')
    print(json.dumps(dict(target=args.target, packages=record['packages'], sysroot=str(sysroot))), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--profiles', type=Path, default=ROOT / 'verification/linux-gnu-targets.toml')
    parser.add_argument('--rustc', default=os.environ.get('RUSTC', 'rustc'))
    parser.add_argument('--target', required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--cache', type=Path, help='显式复用已有下载；逐件核对URL及摘要，保持失败目录只读')
    prepare(parser.parse_args())


if __name__ == '__main__':
    main()
