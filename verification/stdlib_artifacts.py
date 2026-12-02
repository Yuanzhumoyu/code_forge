"""用 Cargo 的实际产物核验生态优化档位，不把宿主构建工具或文件名当成目标编译证据。"""
import json
import tomllib
from pathlib import Path


def cargo_delivery(stdout, manifest, target, level, directories, *, required_rlibs=frozenset()):
    """--target 始终显式设置：Cargo 将目标产物放进 triple 子树，宿主工具仍在 debug 下。"""
    messages = [json.loads(line) for line in stdout.splitlines() if line.strip()]
    if not messages or messages[-1] != {'reason': 'build-finished', 'success': True}:
        raise ValueError('Cargo 未完整交付目标生态')
    roots = tuple(path.resolve() for path in directories)
    units, programs = [], []
    delivered = set()
    for row in messages:
        if row.get('reason') != 'compiler-artifact':
            continue
        # 目录由本次命令显式拥有；名字恰好含 triple 的其他目录不是目标产物。
        lanes = set()
        for filename in row['filenames']:
            path = Path(filename).resolve()
            owners = [path.relative_to(root) for root in roots if path.is_relative_to(root)]
            if len(owners) != 1 or len(owners[0].parts) < 2 or owners[0].parts[0] not in (target, 'debug'):
                raise ValueError(f'Cargo 产物不属于本次目标或宿主构建目录：{filename}')
            lanes.add(owners[0].parts[0])
        if len(lanes) != 1:
            raise ValueError('Cargo 同一编译单元缺少产物或混入其他目录')
        if lanes == {'debug'}:
            if row.get('executable'):
                raise ValueError('宿主可执行物不能替代目标生态程序')
            continue
        profile = row['profile']
        if profile['opt_level'] != level or profile['test'] is not False:
            raise ValueError(f"目标 Cargo 单元 {row['target']['name']} 的真实档位为 "
                             f"O{profile['opt_level']}，请求 O{level}（test={profile['test']}）")
        units.append({'package': row['package_id'], 'name': row['target']['name'], 'kind': row['target']['kind'],
                      'profile': profile, 'fresh': row['fresh']})
        # 只接受锁定包在目标目录和正确档位交付的库；fresh 不代表本轮重新编译。
        if (row['package_id'] in required_rlibs and not row.get('executable')
                and row['target']['kind'] in (['lib'], ['rlib'])
                and row['target'].get('crate_types') in (['lib'], ['rlib'])
                and any(Path(f).suffix == '.rlib' for f in row['filenames'])):
            delivered.add(row['package_id'])
        if row.get('executable'):
            exe = Path(row['executable']).resolve()
            if (Path(row['manifest_path']).resolve() != manifest or row['target']['kind'] != ['bin']
                    or exe not in [Path(f).resolve() for f in row['filenames']]):
                raise ValueError('生态可执行产物并非指定 manifest 的目标程序')
            programs.append(row)
    if len(programs) != 1:
        raise ValueError('生态程序必须交付唯一 Cargo 根可执行产物')
    missing = required_rlibs - delivered
    if missing:
        raise ValueError('未交付锁定的目标 Rust 库：' + ', '.join(sorted(missing)))
    return programs[0], units


def locked_target_rlibs(manifest, lockfile):
    """仅显式选择此契约的独立夹具要求全量直接目标 rlib；不推测通用 Cargo 工程的活跃依赖。"""
    with manifest.open('rb') as stream:
        data = tomllib.load(stream)
    pkg = data['package']
    metadata = pkg.get('metadata', {})
    if 'forge-delivery' not in metadata:
        return frozenset()
    if metadata['forge-delivery'] != {'target-rlibs': 'all-direct-registry'}:
        raise ValueError('未知的生态交付契约')
    # Cargo.lock 的根边不保留依赖种类和 cfg。只处理独立工作区、无条件 registry 依赖；
    # 不能据此推断复杂工程中哪些库由目标加载，更不能把宿主过程宏算作目标 rlib。
    if data.get('workspace') != {} or {'target', 'build-dependencies', 'dev-dependencies'} & data.keys():
        raise ValueError('全量目标库契约要求独立工作区及无条件的普通依赖')
    names = set()
    for alias, spec in data.get('dependencies', {}).items():
        spec = {'version': spec} if isinstance(spec, str) else spec
        if (not isinstance(spec, dict) or 'version' not in spec or spec.get('optional', False)
                or set(spec) - {'package', 'version', 'features', 'default-features', 'optional', 'registry'}):
            raise ValueError(f'无法从锁文件证明无条件 registry 依赖：{alias}')
        name = spec.get('package', alias)
        if name in names:
            raise ValueError(f'同一包的多个直接别名需要 Cargo 解析图：{name}')
        names.add(name)
    with lockfile.open('rb') as stream:
        lock = tomllib.load(stream)
    packages = lock['package']
    roots = [p for p in packages if 'source' not in p and
             (p['name'], p['version']) == (pkg['name'], pkg['version'])]
    if lock.get('version') != 4 or len(roots) != 1 or not names:
        raise ValueError('需要非空的直接目标库以及 v4 锁文件内的唯一根包')
    required = {}
    for edge in roots[0].get('dependencies', []):
        # Cargo 仅在必要时限定锁边的版本和来源；不依赖包名与 Rust target.name 的拼写关系。
        matches = []
        for p in packages:
            name, version, source = p['name'], p['version'], p.get('source')
            if edge in (name, f'{name} {version}', f'{name} {version} ({source})'):
                matches.append(p)
        if len(matches) != 1 or not matches[0].get('source', '').startswith('registry+'):
            raise ValueError(f'锁边无法唯一解析为 registry 包：{edge}')
        p, = matches
        if p['name'] in required:
            raise ValueError(f'根包的同名锁边不唯一：{edge}')
        required[p['name']] = f"{p['source']}#{p['name']}@{p['version']}"
    if required.keys() != names:
        raise ValueError('manifest 声明的直接包与根包的锁边不同')
    return frozenset(required.values())
