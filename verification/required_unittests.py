"""正式门禁只接受实际通过的 unittest；各测试模块仍可单独运行或按名称筛选调试。"""
import importlib
from pathlib import Path
import sys
import unittest


def run_required(names, stream):
    if not names or len(names) != len(set(names)):
        print('必需测试模块清单为空或重复', file=stream)
        return 1
    for name in names:
        if not name.isidentifier() or not name.startswith('test_'):
            print(f'不是本地测试模块名：{name}', file=stream)
            return 1
        path = Path(__file__).resolve().with_name(name + '.py')
        if not path.is_file():
            print(f'缺少必需测试模块：{name}', file=stream)
            return 1
        try:
            module = importlib.import_module(name)
            if Path(module.__file__).resolve() != path:
                raise ValueError(f'加载的测试模块不是指定文件：{path}')
            suite = unittest.TestLoader().loadTestsFromModule(module)
            planned = suite.countTestCases()
            if not planned:
                print(f'{name} 没有必需用例', file=stream)
                return 1
            result = unittest.TextTestRunner(stream=stream, verbosity=2).run(suite)
        except SystemExit as error:
            # 某些测试的前置探测会主动 exit(0)；此时根本没有完整结果。
            print(f'{name} 未交付测试结果即退出：{error.code}', file=stream)
            return 1
        # expectedFailure 也不是通过的断言；自定义套件少跑用例不能被其他模块的成功抵消。
        if (result.testsRun != planned or result.skipped or result.expectedFailures
                or not result.wasSuccessful()):
            print(f'{name} 必需用例未全部通过：planned={planned} ran={result.testsRun} '
                  f'skipped={len(result.skipped)} expectedFailures={len(result.expectedFailures)}', file=stream)
            return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(run_required(sys.argv[1:], sys.stderr))
