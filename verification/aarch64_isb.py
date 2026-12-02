"""只检查独立反汇编中从链接入口到正常返回的直线调用路径；这不是动态执行证明。"""
from pathlib import Path
import argparse, hashlib, json, re, subprocess, time
from elf import inspect_image


def need(value, reason):
    if not value:
        raise ValueError(reason)


def review(text, entry, allow_memmove=False):
    # --gc-sections 仍可能保留同节中的其他函数，不能在整份反汇编里搜索 isb 计数。
    labels = re.findall(r'^([0-9a-f]+) <barrier_probe>:$', text, re.M)
    need(len(labels) == 1 and int(labels[0], 16) == entry, 'wrong entry')
    rows = {}
    for addr, raw, op, args in re.findall(r'^\s*([0-9a-f]+):[ \t]+([0-9a-f]{8})[ \t]+([a-z0-9.]+)([^\r\n]*)$', text, re.M):
        pc = int(addr, 16)
        need(pc not in rows, 'aliased instruction')
        rows[pc] = int(raw, 16), op, args.strip()
    pc = entry
    stack, path, barriers, seen = [], [], [], set()
    # 不推测间接/有条件跳转；编译器若改变形状就留下现场，不能误收位于死代码的屏障。
    memory = re.findall(r'^([0-9a-f]+) <memmove>:$', text, re.M) if allow_memmove else []
    need(len(memory) <= 1, 'ambiguous memmove')
    copies = []
    while len(path) < 2048:
        state = pc, tuple(stack)
        need(pc in rows and state not in seen, 'missing or cyclic instruction')
        seen.add(state)
        word, op, args = rows[pc]
        path.append(pc)
        if op == 'isb':
            need(word == 0xd5033fdf and args in ('', 'sy'), 'wrong ISB domain or encoding')
            barriers.append(pc)
        elif op in ('b', 'bl'):
            mask = 0x03ffffff
            imm = word & mask
            offset = (imm - (1 << 26) if imm & (1 << 25) else imm) * 4
            dest = re.fullmatch(r'0x([0-9a-f]+)(?: <[^\n]+>)?', args)
            need(word >> 26 == (0b100101 if op == 'bl' else 0b000101) and dest and pc + offset == int(dest[1],16), 'different branch destination')
            # 外部 memmove 由单独编译的真实字节运行时提供。只把调用返回边接回；
            # 不用运行时的指令充当被测指令，更不把静态调用边报告为动态执行。
            if op == 'bl' and memory and pc + offset == int(memory[0], 16):
                copies.append(pc)
                pc += 4
                continue
            if op == 'bl': stack.append(pc + 4)
            pc += offset
            continue
        elif op == 'ret':
            need(word == 0xd65f03c0 and args in ('', 'x30'), 'indirect return')
            if not stack:
                need(len(barriers) == 1, 'expected exactly one reachable isb sy')
                return dict(entry=entry, reachable=path, memoryCalls=copies, isb=barriers[0], instruction='d5033fdf')
            pc = stack.pop()
            continue
        else:
            need(op in ('mov','movk','and','sub','add','stp','ldp','str','ldr','stur','ldur','nop'), 'unexpected probe instruction: '+op)
        pc += 4
    raise ValueError('unterminated probe')


def controls():
    label = '0000000000000010 <barrier_probe>:\n'
    root = '  10: 94000004 bl 0x20 <helper>\n  14: d65f03c0 ret\n'
    body = '  20: d5033fdf isb\n  24: d65f03c0 ret\n'
    good = [root+body, root.replace('94000004 bl', '14000004 b')+body, '  10: d5033fdf isb sy\n  14: d65f03c0 ret\n']
    bad = [root+body.replace('d5033fdf isb','d5033bbf dmb ish'), root+body.replace('d5033fdf','d50330df'), root+body.replace('isb','isb #0'), root.replace('0x20','0x24')+body, '  10: d65f03c0 ret\n'+body, root+body.replace('d65f03c0 ret','d5033fdf isb\n  28: d65f03c0 ret'), root.replace('94000004 bl 0x20','14000000 b 0x10')+body, root+body.replace('d65f03c0 ret','d61f0000 br x0')]
    for sample in good: review(label+sample, 16)
    for sample in bad:
        try: review(label+sample, 16)
        except ValueError: pass
        else: raise ValueError('negative control accepted')
    return dict(positive=len(good),negative=len(bad),compilerInvocations=0,guestExecutions=0)

def run(args):
    root = Path(__file__).resolve().parents[1]
    fixture = root / 'crates/tools/forge-rustc/tests/fixtures/aarch64_isb.rs'
    out = args.output.resolve() / ('isb-' + str(time.time_ns()))
    out.mkdir(parents=True, exist_ok=False)
    def digest(p):
        with p.open('rb') as f:
            return hashlib.file_digest(f, 'sha256').hexdigest()
    memory_src = fixture.parent / 'linux_abi/hva_mixed/memory.c'
    inputs = [fixture, memory_src, args.clang, args.backend, args.rustc, args.linker, args.objdump, Path(__file__).resolve()]
    snapshot = {str(p): digest(p) for p in inputs}
    report = dict(inputs=snapshot, controls=controls(), target=args.target, rows=[], accepted=False,
                  guestExecutions=0, fullAuditAccepted=False)
    def job(directory, label, cmd):
        cmd = list(map(str, cmd))
        (directory / (label + '.json')).write_text(json.dumps(cmd), encoding='utf8')
        with (directory / (label + '.stdout')).open('xb') as stdout, (directory / (label + '.stderr')).open('xb') as stderr:
            subprocess.run(cmd, cwd=directory, stdout=stdout, stderr=stderr, timeout=120, check=True)
    try:
        support = out/'memory.o'
        job(out, 'memory', [args.clang, '--target='+args.target, '-O2', '-ffreestanding', '-fno-builtin',
                            '-fno-stack-protector', '-ffunction-sections', '-c', memory_src, '-o', support])
        job(out, 'disassemble-memory', [args.objdump, '-dr', support])
        lib = (out/'disassemble-memory.stdout').read_text(encoding='utf8')
        need(len(re.findall(r'^\w+ <memmove>:$', lib, re.M)) == 1 and
             not re.search(r'^\s*[0-9a-f]+:\s+[0-9a-f]{8}\s+(?:isb|bl|blr|br)\b', lib, re.M)
             and 'R_AARCH64_' not in lib, 'nonlocal or barrier-bearing runtime')
        report['memoryObject'] = digest(support)
        for impl in ('llvm', 'forge'):
            for level in (0, 2):
                for mode in ('spin_loop', 'explicit_isb'):
                    d = out / f'{impl}-O{level}-{mode}'
                    d.mkdir()
                    obj, image = d/'probe.o', d/'probe.elf'
                    job(d, 'compile', [args.rustc, '--target', args.target, '--sysroot', args.sysroot,
                        '--edition=2024', '--crate-type=lib', '--crate-name=barrier', '-Cpanic=abort',
                        '-Ccodegen-units=1', '-Crelocation-model=static', f'-Copt-level={level}',
                        *(['-Zcodegen-backend='+str(args.backend)] if impl=='forge' else []),
                        *(['--cfg', 'explicit_isb'] if mode=='explicit_isb' else []), fixture, '--emit=obj='+str(obj)])
                    job(d, 'link', [args.linker, '--static', '--gc-sections', '--entry=barrier_probe', obj, support, '-o', image])
                    meta = inspect_image(image.read_bytes())
                    need(meta['executable'] and meta['identity']['machine']==183 and not meta['interpreter'] and not meta['needed'], 'not a freestanding AArch64 image')
                    job(d, 'disassemble', [args.objdump, '-d', image])
                    listing = d/'disassemble.stdout'
                    proof = review(listing.read_text(encoding='utf8'), meta['entry'], allow_memmove=True)
                    report['rows'].append(dict(implementation=impl, level=level, mode=mode, object=digest(obj),
                                               image=digest(image), disassembly=digest(listing), identity=meta['identity'], proof=proof))
        need(snapshot == {str(p):digest(p) for p in inputs} and len(report['rows'])==8, 'inputs changed or missing probes')
        report['accepted'] = True
    finally:
        (out/'result.json').write_text(json.dumps(report,indent=2)+'\n',encoding='utf8')
        print(out/'result.json', len(report['rows']), 'verified object paths', flush=True)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--target', required=True)
    for name in ('sysroot','rustc','clang','backend','linker','objdump','output'):
        parser.add_argument('--'+name, type=lambda s: Path(s).resolve(), required=True)
    run(parser.parse_args())
