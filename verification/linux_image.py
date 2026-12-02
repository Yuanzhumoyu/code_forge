"""显式组装Linux测试映像，统一路径归属、ELF闭包与newc归档。"""
import gzip
import hashlib
from pathlib import Path, PurePosixPath
import re

from elf import guest_path, inspect_image, require, static_executable, validate_images

DIRECTORIES = {'dev': 0o040755, 'proc': 0o040755, 'sys': 0o040755,
               'tmp': 0o041777, 'tests': 0o040755}
RESERVED = {'init', 'tests.tsv', 'test-environment.tsv', 'test-resource-limits.tsv', 'TRAILER!!!', *DIRECTORIES}
MOUNTED = {'dev', 'proc', 'sys', 'tmp'}
# Linux共用UAPI以字节计数，PATH_MAX包含结尾NUL；不能用Unicode字符数代替。
NAME_MAX, PATH_MAX = 255, 4096


def _path(name):
    guest_path(name)
    require(len(name.encode()) + 1 <= PATH_MAX, '客体路径超过Linux PATH_MAX字节上限')
    require(all(len(part.encode()) <= NAME_MAX for part in name.split('/')),
            '客体文件名超过Linux NAME_MAX字节上限')


class LinuxImage:
    def __init__(self):
        self.files = {}
        self.tests = []
        self.test_images = {}
        self.runtime_images = {}
        self.inputs = []
        self.environment = {}
        self.resource_limits = {}
        self.directories = set(DIRECTORIES)

    def _add(self, name, local, mode, elf=False):
        _path(name)
        parents = PurePosixPath(name).parents
        require('init' not in self.files, '客体映像已经封装')
        require(name not in RESERVED and name.split('/')[0] not in MOUNTED,
                f'{name}覆盖客体系统路径')
        require(name not in self.files and name not in self.directories
                and not any(parent.as_posix() in self.files for parent in parents),
                f'{name}与已有客体文件冲突')
        require(not any(parent.as_posix() in RESERVED - set(DIRECTORIES) for parent in parents),
                f'{name}与客体保留文件冲突')
        local = Path(local).resolve()
        data = local.read_bytes()
        record = {'name': name, 'path': str(local), 'sha256': hashlib.sha256(data).hexdigest()}
        image = inspect_image(data) if elf else None
        if image is not None:
            record['elf'] = image
        self.files[name] = (mode, data)
        self.directories.update(parent.as_posix() for parent in parents if str(parent) != '.')
        self.inputs.append(record)
        return image

    def add_test(self, name, executable):
        # libtest只是普通客体程序的一种调用协议；完整集合的参数由此处统一拥有。
        self.add_program(name, executable, ('--test-threads=1', '--format=json',
                         '-Zunstable-options', '--show-output', '--report-time'))

    def add_program(self, name, executable, arguments=()):
        require(re.fullmatch(r'[a-z0-9_-]+', name) is not None, '测试名称只能包含小写字母、数字、下划线与连字符')
        require(not isinstance(arguments, str), '客体程序参数须逐项提供')
        arguments = tuple(arguments)
        require(all(isinstance(value, str) and not any(c in value for c in '\0\t\r\n') for value in arguments),
                '客体程序参数不能包含NUL或TSV分隔符')
        image = self._add('tests/' + name, executable, 0o100755, elf=True)
        self.test_images['tests/' + name] = image
        self.tests.append((name, '/tests/' + name, *arguments))

    def add_runtime(self, name, executable):
        self.runtime_images[name] = self._add(name, executable, 0o100755, elf=True)

    def add_input(self, name, local):
        self._add(name, local, 0o100644)

    def add_environment(self, name, value):
        """显式传给测试子进程，独立于宿主环境；拒绝重复和会破坏 TSV 边界的值。"""
        require('init' not in self.files, '客体映像已经封装')
        require(isinstance(name, str) and re.fullmatch(r'[A-Za-z_][A-Za-z0-9_]*', name) is not None,
                '测试环境变量名无效')
        require(name != 'LD_LIBRARY_PATH', '运行库搜索目录由已验证的 ELF 闭包管理')
        require(name not in self.environment, '测试环境变量重复')
        require(isinstance(value, str) and not any(character in value for character in '\0\t\r\n'),
                '测试环境变量值不能包含 NUL 或 TSV 分隔符')
        self.environment[name] = value

    def validate(self):
        validate_images(self.test_images, self.runtime_images)

    def set_resource_limits(self, memory_bytes=None, tasks=None):
        """限额属于客体执行策略；以字节和任务数传输，不从宿主位宽或ISA推断。"""
        require('init' not in self.files, '客体映像已经封装')
        require(not self.resource_limits, '测试资源限额重复配置')
        selected = {}
        for name, value in [('memory_bytes', memory_bytes), ('tasks', tasks)]:
            if value is not None:
                require(type(value) is int and 0 < value < 2**64 - 1, '测试资源限额必须为正的有限u64整数')
                selected[name] = value
        self.resource_limits = selected

    def finish(self, init):
        self.validate()
        require('init' not in self.files, '客体映像已经封装')
        init = Path(init).resolve()
        data = init.read_bytes()
        # 兼容内核可由64位init启动32位静态程序，不要求所有映像共享架构。
        identity = static_executable(data)
        self.files['init'] = (0o100755, data)
        self.files['tests.tsv'] = (0o100644, ('\n'.join('\t'.join(row) for row in self.tests) + '\n').encode())
        self.files['test-environment.tsv'] = (0o100644,
            ''.join(f'{name}\t{value}\n' for name, value in sorted(self.environment.items())).encode())
        self.files['test-resource-limits.tsv'] = (0o100644,
            ''.join(f'{name}\t{value}\n' for name, value in sorted(self.resource_limits.items())).encode())
        self.inputs.append({'name': 'init', 'path': str(init), 'sha256': hashlib.sha256(data).hexdigest(),
                            'elf': identity})
        return identity

    def write_archive(self, destination):
        require('init' in self.files, '客体映像尚未封装')
        archive(self.files, destination)


def archive(files, destination):
    """按Linux官方newc线格式流式压缩；偏移按解压后的字节数计算，与宿主布局无关。"""
    entries = {name: (mode, b'') for name, mode in DIRECTORIES.items()}
    for name, (mode, data) in files.items():
        _path(name)
        require(name != 'TRAILER!!!' and mode & 0o170000 == 0o100000, '归档只接受普通客体文件')
        for parent in reversed(PurePosixPath(name).parents):
            if str(parent) != '.':
                entries.setdefault(parent.as_posix(), (0o040755, b''))
                parent_mode, parent_data = entries[parent.as_posix()]
                require(not parent_data and parent_mode & 0o170000 == 0o040000,
                        '客体文件不能同时充当目录')
        require(name not in entries, f'{name}与客体目录冲突')
        entries[name] = (mode, data)
    entries['TRAILER!!!'] = (0, b'')
    # 内核直接识别gzip包裹的newc；不先生成巨大的中间cpio，也不把时间或文件名写入头部。
    # level=1控制验证启动前的压缩耗时；低压缩等级仍能去掉测试ELF中的大量重复字节。
    with Path(destination).open('xb') as stream, gzip.GzipFile(
            filename='', mode='wb', fileobj=stream, compresslevel=1, mtime=0) as output:
        for index, (name, (mode, data)) in enumerate(entries.items(), 1):
            encoded = name.encode() + b'\0'
            values = [index, mode, 0, 0, 1, 0, len(data), 0, 0, 0, 0, len(encoded), 0]
            require(all(0 <= value <= 0xffffffff for value in values), 'newc字段超出32位线格式')
            output.write(b'070701' + b''.join(f'{value:08x}'.encode() for value in values))
            output.write(encoded)
            output.write(b'\0' * (-output.tell() % 4))
            output.write(data)
            output.write(b'\0' * (-output.tell() % 4))
