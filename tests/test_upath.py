"""Unix-form names to AmigaDOS names, and the ABIv11 soft-link check built on them.

The expected conversions are those of posixc's __path_u2a (compiler/crt/posixc
/__upath.c, the same in mainline and in the ABIv11 sources); upath_aros.c was
compared with that function over two million generated names on 2026-12-19.
"""
from pathlib import Path
import subprocess
import tempfile
import unittest
from test_socket_boundary import function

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


class SoftLinkProbe(unittest.TestCase):
    """rs_lstat of ABIv11 against a scripted DOS: link, not a link, unknown."""

    def harness(self):
        source = (CSRC / 'compat.c').read_text()
        start = source.index('enum { RS_LINK_UNKNOWN')
        # The answer is kept for the program's life; here each case sets it.
        names = function(source, 'static int rs_unix_names_locked(')
        assert 'static int known = -1;' in names
        parts = [names.replace('static int known = -1;', ''),
                 function(source, 'static char *rs_dos_name_locked('),
                 source[start:source.index('\n', start)],
                 function(source, 'static int rs_soft_link_probe('),
                 function(source, 'static int rs_lstat(')]
        return r'''
#include <assert.h>
#include <errno.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <sys/types.h>
#include "upath_aros.h"
typedef char *STRPTR;
typedef intptr_t BPTR;
typedef long LONG;
struct FileLock { void *fl_Task; };
#define BADDR(x) ((void *)(x))
#define SHARED_LOCK (-2)
#define ERROR_OBJECT_IN_USE 202
#define ERROR_DIR_NOT_FOUND 204
#define ERROR_OBJECT_NOT_FOUND 205
#define ERROR_ACTION_NOT_KNOWN 209
#define ERROR_OBJECT_WRONG_TYPE 212
#define ERROR_NOT_IMPLEMENTED 236
static const char *cwd;
static int lstat_rc, lstat_errno; static mode_t lstat_mode;
static LONG lock_error, readlink_result, readlink_error, last_error;
static char locked[8192], asked[256]; static int locks, unlocks;
static struct FileLock the_lock;
static int known = -1;
static char *getcwd_mock(char *buf, size_t size) {
    if (strlen(cwd) >= size) { errno = ERANGE; return NULL; }
    return strcpy(buf, cwd);
}
#define getcwd getcwd_mock
static int lstat_mock(const char *p, struct stat *s) {
    (void)p; memset(s, 0, sizeof *s);
    if (lstat_rc < 0) { errno = lstat_errno; return -1; }
    s->st_mode = lstat_mode; s->st_size = 99; return 0;
}
#define lstat lstat_mock
static STRPTR FilePart(STRPTR p) {
    STRPTR name = p;
    for (; *p; p++) if (*p == '/' || *p == ':') name = p + 1;
    return name;
}
static BPTR Lock(STRPTR name, LONG mode) {
    (void)mode; locks++; snprintf(locked, sizeof locked, "%s", name);
    if (lock_error) { last_error = lock_error; return 0; }
    return (BPTR)&the_lock;
}
static void UnLock(BPTR lock) { assert(lock == (BPTR)&the_lock); unlocks++; }
static LONG IoErr(void) { return last_error; }
static LONG ReadLink(void *port, BPTR lock, STRPTR name, STRPTR buf, LONG size) {
    (void)port; (void)lock; snprintf(asked, sizeof asked, "%s", name);
    last_error = readlink_error;
    if (readlink_result > 0) { memset(buf, 'x', 5); buf[5] = 0; (void)size; }
    return readlink_result;
}
''' + '\n'.join(parts) + r'''
#define SCRIPT(c, rc, err, mode, lock_err, rl, rl_err) do { \
    cwd = (c); known = -1; lstat_rc = (rc); lstat_errno = (err); lstat_mode = (mode); \
    lock_error = (lock_err); readlink_result = (rl); readlink_error = (rl_err); \
    locked[0] = asked[0] = 0; locks = unlocks = 0; errno = 0; \
} while (0)
int main(void) {
    struct stat st;
    /* A link, named in Unix form by a -nix program: converted before DOS. */
    SCRIPT("/RAM", 0, 0, S_IFDIR, 0, 5, 0);
    assert(rs_lstat("/RAM/t/link", &st) == 0 && S_ISLNK(st.st_mode) && st.st_size == 5);
    assert(!strcmp(locked, "RAM:t") && !strcmp(asked, "link") && unlocks == 1);
    /* The same program, ".." in the middle: the parent keeps its parent step. */
    SCRIPT("/RAM", 0, 0, S_IFDIR, 0, 5, 0);
    assert(rs_lstat("a/../x", &st) == 0 && S_ISLNK(st.st_mode));
    assert(!strcmp(locked, "a//") && !strcmp(asked, "x"));
    /* A program with AmigaDOS names: left as it is. */
    SCRIPT("RAM:", 0, 0, S_IFDIR, 0, -1, ERROR_OBJECT_NOT_FOUND);
    assert(rs_lstat("RAM:t/dir", &st) == 0 && S_ISDIR(st.st_mode));
    assert(!strcmp(locked, "RAM:t") && !strcmp(asked, "dir"));
    SCRIPT("RAM:", 0, 0, S_IFDIR, 0, -1, ERROR_OBJECT_NOT_FOUND);
    assert(rs_lstat("/x", &st) == 0 && !strcmp(locked, "/"));
    SCRIPT("RAM:", 0, 0, S_IFDIR, 0, -1, ERROR_OBJECT_NOT_FOUND);
    assert(rs_lstat("x", &st) == 0 && !strcmp(locked, ""));
    /* Not a link: each answer that says so. */
    LONG no[] = { ERROR_OBJECT_WRONG_TYPE, ERROR_OBJECT_NOT_FOUND, ERROR_ACTION_NOT_KNOWN, ERROR_NOT_IMPLEMENTED };
    for (size_t i = 0; i < sizeof no / sizeof no[0]; i++) {
        SCRIPT("RAM:", 0, 0, S_IFDIR, 0, -1, no[i]);
        assert(rs_lstat("RAM:d", &st) == 0 && S_ISDIR(st.st_mode));
    }
    SCRIPT("RAM:", 0, 0, S_IFDIR, 0, 0, ERROR_ACTION_NOT_KNOWN); /* FAT: DOSFALSE */
    assert(rs_lstat("FAT:d", &st) == 0 && S_ISDIR(st.st_mode));
    /* No component that could be a link: DOS is not asked. */
    SCRIPT("/RAM", 0, 0, S_IFDIR, 0, 5, 0);
    assert(rs_lstat("a/..", &st) == 0 && S_ISDIR(st.st_mode) && locks == 0);
    SCRIPT("RAM:", 0, 0, S_IFDIR, 0, 5, 0);
    assert(rs_lstat("RAM:", &st) == 0 && S_ISDIR(st.st_mode) && locks == 0);
    /* Unknown is never taken for "not a link". */
    SCRIPT("RAM:", 0, 0, S_IFDIR, 0, -1, ERROR_OBJECT_IN_USE);
    assert(rs_lstat("RAM:d", &st) == -1 && errno == EIO && unlocks == 1);
    SCRIPT("RAM:", 0, 0, S_IFDIR, ERROR_OBJECT_IN_USE, 5, 0);
    assert(rs_lstat("RAM:t/d", &st) == -1 && errno == EIO && unlocks == 0);
    SCRIPT("RAM:", 0, 0, S_IFDIR, ERROR_DIR_NOT_FOUND, 5, 0);
    assert(rs_lstat("RAM:t/d", &st) == -1 && errno == ENOENT);
    /* A dangling link, and a missing name whose parent cannot be read. */
    SCRIPT("RAM:", -1, ENOENT, 0, 0, 5, 0);
    assert(rs_lstat("RAM:gone", &st) == 0 && S_ISLNK(st.st_mode));
    SCRIPT("RAM:", -1, ENOENT, 0, ERROR_OBJECT_IN_USE, 5, 0);
    assert(rs_lstat("RAM:t/gone", &st) == -1 && errno == ENOENT);
    /* Other lstat errors are returned before DOS is asked. */
    SCRIPT("RAM:", -1, EACCES, 0, 0, 5, 0);
    assert(rs_lstat("RAM:x", &st) == -1 && errno == EACCES && locks == 0);
    /* No fixed limit on the length of the parent. */
    static char longname[6000];
    memset(longname, 'a', 5000); strcpy(longname + 5000, "/x");
    SCRIPT("RAM:", 0, 0, S_IFDIR, 0, 5, 0);
    assert(rs_lstat(longname, &st) == 0 && S_ISLNK(st.st_mode) && strlen(locked) == 5000);
    puts("ok");
    return 0;
}
'''

    def test_link_answers(self):
        with tempfile.TemporaryDirectory() as tmp:
            result = run(tmp, [CSRC / 'upath_aros.c'], self.harness())
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, 'ok\n')


if __name__ == '__main__':
    unittest.main()
