"""按ELF gABI核对客体映像及显式运行库闭包，位宽和端序由文件自身决定。"""
from pathlib import PurePosixPath
import struct


class ElfError(ValueError):
    """映像或客体路径不满足载入前置条件，优化模式下仍须拒绝。"""


def require(condition, message):
    if not condition:
        raise ElfError(message)


def guest_path(name):
    require(isinstance(name, str), '客体路径必须是字符串')
    path = PurePosixPath(name)
    require(path.parts and str(path) == name and not path.is_absolute(), '客体路径必须是规范相对路径')
    require('..' not in path.parts and '\\' not in name and '\0' not in name, '客体路径越界')
    return name


def inspect_image(data):
    """只消费程序头；无需目标工具、节表或宿主架构分派。"""
    require(len(data) >= 16 and data[:4] == b'\x7fELF', '客体映像必须是实际ELF')
    bits, order = data[4], data[5]
    require(bits in (1, 2) and order in (1, 2) and data[6] == 1, 'ELF编码或版本无效')
    endian = '<' if order == 1 else '>'
    header = struct.Struct(endian + ('HHIIIIIHHHHHH' if bits == 1 else 'HHIQQQIHHHHHH'))
    require(len(data) >= 16 + header.size, 'ELF头部截断')
    kind, machine, version, address, table, _, _, size, stride, count, _, _, _ = header.unpack_from(data, 16)
    program = struct.Struct(endian + ('IIIIIIII' if bits == 1 else 'IIQQQQQQ'))
    require(kind in (2, 3) and version == 1 and size == 16 + header.size, 'ELF不是载入映像')
    require(0 < count < 0xffff and stride == program.size and table >= size, 'ELF程序表无效')
    require(table + count * stride <= len(data), 'ELF程序表截断')
    loads, dynamic, interpreter = [], None, None
    for index in range(count):
        values = program.unpack_from(data, table + index * stride)
        if bits == 1:
            tag, offset, virtual, _, length, memory, flags, align = values
        else:
            tag, flags, offset, virtual, _, length, memory, align = values
        require(offset + length <= len(data), 'ELF段截断')
        if tag == 1:
            require(length <= memory and virtual + memory <= 1 << (32 if bits == 1 else 64), 'ELF载入段大小无效')
            require(align in (0, 1) or (align & (align - 1) == 0 and offset % align == virtual % align), 'ELF载入段对齐无效')
            loads.append((virtual, offset, length, memory, flags))
        elif tag == 3:
            require(interpreter is None and length > 1, 'ELF加载器为空或重复')
            payload = data[offset:offset + length]
            require(payload.endswith(b'\0') and b'\0' not in payload[:-1], 'ELF加载器字符串无效')
            interpreter = payload[:-1].decode('utf-8')
            require(interpreter.startswith('/'), 'ELF加载器必须使用绝对客体路径')
            guest_path(interpreter[1:])
        elif tag == 2:
            require(dynamic is None, 'ELF动态表重复')
            entry = struct.Struct(endian + ('iI' if bits == 1 else 'qQ'))
            require(length and length % entry.size == 0, 'ELF动态表无效')
            dynamic = []
            for current in range(offset, offset + length, entry.size):
                key, value = entry.unpack_from(data, current)
                if key == 0:
                    break
                dynamic.append((key, value))
            else:
                raise ElfError('ELF动态表缺少结束标记')
    # 运行库可以仅提供数据；测试或加载器的可执行入口由其角色另行验证。
    require(loads, 'ELF缺少载入段')
    needed, soname = [], None
    dynamic = dynamic or []
    if any(key in (1, 14) for key, _ in dynamic):
        strings = [value for key, value in dynamic if key == 5]
        lengths = [value for key, value in dynamic if key == 10]
        require(len(strings) == len(lengths) == 1 and lengths[0] > 0, 'ELF动态字符串表无效')
        start, length = strings[0], lengths[0]
        sources = {offset + start - virtual for virtual, offset, file_size, _, _ in loads
                   if virtual <= start and start + length <= virtual + file_size}
        require(len(sources) == 1, 'ELF动态字符串表未完整载入或映射冲突')
        source = next(iter(sources))
        payload = data[source:source + length]
        for key, offset in dynamic:
            if key not in (1, 14):
                continue
            require(offset < length and b'\0' in payload[offset:], 'ELF动态库名称截断')
            name = payload[offset:].split(b'\0', 1)[0].decode('utf-8')
            # gABI允许依赖直接指定路径；路径归属由客体闭包核对，不能假定全是裸库名。
            guest_path(name[1:] if name.startswith('/') else name)
            if key == 1:
                needed.append(name)
            else:
                require(soname is None, 'ELF库名称重复')
                soname = name
    # PowerPC64 ELFv1的入口指向数据段中的函数描述符。这里只核对入口已映射且映像
    # 含代码段，不能把e_entry一律视作指令地址；实际ABI启动由配置的Linux内核验收。
    executable = (address != 0 and any(virtual <= address < virtual + memory
                                      for virtual, _, _, memory, _ in loads)
                  and any(memory and flags & 1 for _, _, _, memory, flags in loads))
    return {'identity': {'bits': 32 if bits == 1 else 64, 'byte_order': 'little' if order == 1 else 'big',
                         'machine': machine}, 'entry': address, 'executable': executable,
            'interpreter': interpreter, 'needed': needed, 'soname': soname}


def validate_images(tests, runtime):
    """所有动态依赖必须显式提供，不能向宿主或客体的未知默认路径补查。"""
    require(tests, '缺少客体测试映像')
    images = {}
    for name, image in [*tests.items(), *runtime.items()]:
        guest_path(name)
        require(name not in images, '客体映像路径重复')
        images[name] = image
    for name, image in images.items():
        if name in tests:
            require(image['executable'], f'{name}缺少有效测试入口')
        interpreter = image['interpreter']
        if interpreter is not None:
            require(interpreter[1:] in runtime and runtime[interpreter[1:]]['executable'], f'{name}缺少有效加载器{interpreter}')
            require(runtime[interpreter[1:]]['identity'] == image['identity'], f'{name}的加载器架构不匹配')
        for dependency in image['needed']:
            path = guest_path(dependency[1:] if dependency.startswith('/') else dependency) if '/' in dependency else 'lib/' + dependency
            require(path in runtime, f'{name}缺少动态运行库{dependency}')
            require(runtime[path]['identity'] == image['identity'], f'{name}的运行库{dependency}架构不匹配')


def static_executable(data):
    """init在运行库就绪之前启动，必须拥有入口且完全静态链接。"""
    image = inspect_image(data)
    require(image['executable'], 'ELF缺少已映射入口或代码段')
    require(image['interpreter'] is None, '静态程序不能依赖PT_INTERP动态加载器')
    require(not image['needed'], '静态程序不能依赖DT_NEEDED共享库')
    return image['identity']
