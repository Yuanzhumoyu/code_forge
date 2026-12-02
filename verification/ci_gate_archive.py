"""保存本次门禁报告指向的原始日志；失败、跳过与未产出报告均不转换为通过。"""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys


def require(ok, message):
    if not ok:
        raise ValueError(message)


def archive(root, output, steps, previous, exit_code):
    exported = (output / 'gate.json').read_bytes()
    report = json.loads(exported)
    rows = report['steps']
    ids = [s['step'] for s in rows]
    require(ids and len(ids) == len(steps) == len(set(ids)) and set(ids) == set(steps), '门禁步骤遗漏或重复')
    states = ('passed', 'failed', 'skipped', 'unsupported')
    require(all(re.fullmatch(r'[A-Za-z0-9_-]+', name) for name in ids), '非法步骤名称')
    require(all(s['status'] in states for s in rows), '未知门禁状态')
    require(all(type(report[k]) is int and report[k] == sum(s['status'] == k for s in rows) for k in states), '报告计数不一致')
    require(report['ok'] is (report['passed'] == len(rows)) and report['ok'] is (exit_code == 0), '门禁结果与进程退出不符')
    # 子进程确实退出 0 才能标记通过。外层退出码和汇总计数不能替代逐项终态；
    # 退出 0 后仍可能因缺测而失败，这种失败的原始日志也要保留。
    for row in rows:
        require('exit_code' in row, '步骤缺少子进程退出记录')
        code = row['exit_code']
        require(code is None or type(code) is int, '子进程退出码类型不正确')
        require(row['status'] != 'passed' or code == 0, '通过步骤缺少子进程成功退出记录')
    gate_root = (root / 'target/gate').resolve(strict=True)
    paths = [Path(s['log']).resolve(strict=True) for s in rows]
    run = paths[0].parent
    require(run.parent == gate_root and re.fullmatch(r'\d+-\d+', run.name) and run.name not in previous, '旧运行或不属于此仓库')
    require((run/'report.json').read_bytes() == exported, '原始报告与导出不一致')
    require(all(p == run / (name + '.log') and p.is_file() for p,name in zip(paths,ids)), '日志来自其他运行')
    logs = output / 'logs'
    logs.mkdir()
    saved = {}
    for name, path, row in zip(ids, paths, rows):
        digest = hashlib.sha256(); size = 0
        with path.open('rb') as src, (logs / path.name).open('xb') as dest:
            for block in iter(lambda:src.read(1 << 20), b''):
                digest.update(block); size += len(block); dest.write(block)
        # runner 在平台/文档判断前建日志；未启动的步骤可有空原件，但必须保留原因。
        if not size:
            require(row['status'] != 'passed' and row['exit_code'] is None
                    and isinstance(row.get('reason'), str) and row['reason'].strip(), '步骤缺少原始日志')
        saved[name] = dict(bytes=size, sha256=digest.hexdigest(), file='logs/' + path.name)
    return dict(run=run.name, gatePassed=report['ok'], reportSHA256=hashlib.sha256(exported).hexdigest(), logs=saved)


def selection(plan, steps, subset):
    """与 Plan::select 相同：按清单选整个子集，不自行过滤未支持的平台。"""
    require(bool(steps) != (subset is not None), '必须且只能选择具名步骤或一个子集')
    if subset is not None:
        require(subset in plan['subsets'], '未知门禁子集')
        names = [s['id'] for s in plan['steps'] if subset in s['groups']]
        args = ['--subset', subset]
    else:
        names = list(steps)
        require(set(names) <= {s['id'] for s in plan['steps']}, '未知门禁步骤')
        args = [a for name in names for a in ('--step', name)]
    require(names and len(set(names)) == len(names), '门禁选择为空或重复')
    return names, args


def main(root, output, steps, subset=None):
    # 独立目录必须尚不存在。即使 cargo 或归档失败，也保留已有的报告和失败原因。
    output.mkdir(parents=True, exist_ok=False)
    previous = {p.name for p in (root/'target/gate').glob('*')}
    receipt = dict(exitCode=None, archiveComplete=False)
    try:
        manifest = root / 'verification/gates.json'
        raw = manifest.read_bytes()
        names, args = selection(json.loads(raw), steps, subset)
        cmd = ['cargo','run','-p','cargo-forge','--','gate','--manifest',str(manifest),*args,'--report',str(output/'gate.json')]
        receipt.update(command=cmd, expectedSteps=names, manifestSHA256=hashlib.sha256(raw).hexdigest())
        code = subprocess.run(cmd, cwd=root, check=False).returncode
        receipt['exitCode'] = code
        require(manifest.read_bytes() == raw, '运行时门禁清单已改变')
        receipt.update(archive(root, output, names, previous, code), archiveComplete=True)
        return code
    except Exception as exc:
        receipt['error'] = str(exc)
        raise
    finally:
        with (output/'delivery.json').open('x',encoding='utf8') as f:
            json.dump(receipt,f,ensure_ascii=False,indent=2)
            f.write('\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('output', type=Path)
    parser.add_argument('steps', nargs='*')
    parser.add_argument('--subset')
    args = parser.parse_args()
    sys.exit(main(Path(__file__).resolve().parents[1], args.output.resolve(), args.steps, args.subset))
