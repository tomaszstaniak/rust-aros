"""Unix-form names to AmigaDOS names.

The expected conversions are those of posixc's __path_u2a (compiler/crt/posixc
/__upath.c, the same in mainline and in the ABIv11 sources); upath_aros.c was
compared with that function over two million generated names on 2026-12-19.
"""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CSRC = ROOT / 'std-groundwork/libc-aros/csrc'
CC = ['cc', '-std=gnu11', '-Wall', '-Wextra', '-Werror', '-fsanitize=address,undefined']

CONVERSIONS = [
    ('/RAM/dir/x', 'RAM:dir/x'), ('/RAM', 'RAM:'), ('/Work/', 'Work:'), ('/', ':'),
    ('..', '/'), ('../x', '/x'), ('../..', '//'), ('a/../b', 'a//b'), ('/RAM/a/../b', 'RAM:a//b'),
    ('.', ''), ('./x', 'x'), ('a/./b', 'a/b'), ('a//b', 'a/b'), ('a/', 'a/'),
    ('x', 'x'), ('.hidden', '.hidden'), ('..x', '..x'), ('RAM:x', 'RAM:x'), ('RAM:', 'RAM:'), ('', ''),
    ('/dev/null', 'NIL:'), ('/dev/zero', 'ZERO:'), ('/dev/stdin', 'IN:'), ('/dev/stdout', 'OUT:'),
    ('/dev/stderr', 'ERR:'), ('/dev', 'DEV:'), ('/dev/', 'DEV:'), ('/devices/x', 'devices:x'),
]


def run(tmp, sources, driver, args=()):
    c = Path(tmp) / 'driver.c'
    c.write_text(driver)
    binary = Path(tmp) / 'driver'
    built = subprocess.run(CC + [f'-I{CSRC}', str(c), *map(str, sources), '-o', str(binary)],
                           capture_output=True, text=True)
    if built.returncode:
        raise AssertionError(built.stderr)
    return subprocess.run([str(binary), *args], capture_output=True, text=True)


class Conversion(unittest.TestCase):
    def test_posixc_conversions(self):
        driver = r'''
#include <stdio.h>
#include "upath_aros.h"
int main(int argc, char **argv) {
    char buf[64];
    for (int i = 1; i < argc; i++) {
        if (rs_upath_to_dos(argv[i], buf, sizeof buf)) return 1;
        printf("%s\n", buf);
    }
    return 0;
}
'''
        with tempfile.TemporaryDirectory() as tmp:
            result = run(tmp, [CSRC / 'upath_aros.c'], driver, [u for u, _ in CONVERSIONS])
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.split('\n')[:-1], [d for _, d in CONVERSIONS])

    def test_buffer_bounds(self):
        driver = r'''
#include <assert.h>
#include <errno.h>
#include <string.h>
#include "upath_aros.h"
int main(void) {
    char buf[8];
    assert(rs_upath_to_dos("/RAM/x", buf, 7) == 0 && strcmp(buf, "RAM:x") == 0);
    assert(rs_upath_to_dos("/RAM/x", buf, 6) == 0);
    errno = 0;
    assert(rs_upath_to_dos("/RAM/x", buf, 5) == -1 && errno == ENAMETOOLONG);
    assert(rs_upath_to_dos("/dev/null", buf, 4) == -1 && errno == ENAMETOOLONG);
    assert(rs_upath_to_dos("/", buf, 2) == 0 && strcmp(buf, ":") == 0);
    return 0;
}
'''
        with tempfile.TemporaryDirectory() as tmp:
            result = run(tmp, [CSRC / 'upath_aros.c'], driver)
        self.assertEqual(result.returncode, 0, result.stderr)


if __name__ == '__main__':
    unittest.main()
