"""A time set on an open file, against a stand-in for DOS (dates_aros.inc).

A handler dates a changed file when it is closed, so the time is set again
afterwards. Failures on that way cannot be produced on a real system at will;
here each DOS call can be told to fail."""
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
CSRC = ROOT / 'std-groundwork/libc-aros/csrc'
CC = ['cc', '-std=gnu11', '-Wall', '-Wextra', '-Werror', '-Wno-unused-function', '-fsanitize=address,undefined']

DOS = r'''
#include <assert.h>
#include <errno.h>
#include <pthread.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/resource.h>
typedef int32_t LONG; typedef uint32_t ULONG; typedef intptr_t SIPTR;
typedef void *BPTR; typedef char *STRPTR; typedef const char *CONST_STRPTR;
#define BNULL NULL
#define BADDR(x) (x)
#define MAXFILENAMELENGTH 108
#define TICKS_PER_SECOND 50
#define SHARED_LOCK -2
#define DOS_FIB 1
#define MEMF_PUBLIC 0
#define MEMF_CLEAR 0
#define ID_FAT_DISK 0x46415400UL
enum { ERROR_NO_FREE_STORE = 103, ERROR_LINE_TOO_LONG = 120, ERROR_OBJECT_IN_USE = 202, ERROR_DIR_NOT_FOUND = 204,
       ERROR_OBJECT_NOT_FOUND, ERROR_ACTION_NOT_KNOWN = 209, ERROR_WRITE_PROTECTED = 223, ERROR_DISK_WRITE_PROTECTED = 214,
       ERROR_DEVICE_NOT_MOUNTED = 218, ERROR_SEEK_ERROR = 219, ERROR_NOT_IMPLEMENTED = 236 };
struct DateStamp { LONG ds_Days, ds_Minute, ds_Tick; };
struct FileInfoBlock { char fib_FileName[MAXFILENAMELENGTH]; struct DateStamp fib_Date; };
struct DosList { struct { struct { ULONG dol_DiskType; } dol_volume; } dol_misc; };
struct InfoData { BPTR id_VolumeNode; };

/* One file in one directory; a lock or handle on it is &file. */
static struct { char name[300]; int there; LONG days; } file;
static int directory, blocks, locks, exclusive, sets;
static LONG ioerr;
static BPTR current;
static char renamed[300];           /* the name it gets before the next SetFileDate */
static LONG fail_dup, fail_parent, fail_examine, fail_alloc, fail_set;
static LONG IoErr(void) { return ioerr; }
static void SetIoErr(LONG e) { ioerr = e; }
static void *AllocDosObject(int k, void *t) { (void)k; (void)t; if (fail_alloc) return NULL; blocks++; return calloc(1, sizeof(struct FileInfoBlock)); }
static void FreeDosObject(int k, void *p) { (void)k; blocks--; free(p); }
static BPTR give(BPTR p, LONG fail) { if (fail) { ioerr = fail; return BNULL; } locks++; return p; }
static BPTR DupLockFromFH(BPTR h) { return give(h, exclusive ? ERROR_OBJECT_IN_USE : fail_dup); }
static BPTR ParentDir(BPTR l) { (void)l; return give(&directory, fail_parent); }
static BPTR ParentOfFH(BPTR l) { (void)l; return give(&directory, fail_parent); }
static void UnLock(BPTR l) { assert(l); locks--; }
static int Examine(BPTR l, struct FileInfoBlock *f) {
    (void)l; if (fail_examine) { ioerr = fail_examine; return 0; }
    snprintf(f->fib_FileName, sizeof f->fib_FileName, "%s", file.name); f->fib_Date.ds_Days = file.days; return 1;
}
static int ExamineFH(BPTR h, struct FileInfoBlock *f) { return Examine(h, f); }
static BPTR CurrentDir(BPTR d) { BPTR old = current; current = d; return old; }
static int SetFileDate(CONST_STRPTR name, const struct DateStamp *d) {
    sets++;
    if (renamed[0]) { strcpy(file.name, renamed); renamed[0] = 0; }
    assert(current == &directory && !strchr(name, '/') && !strchr(name, ':'));
    if (fail_set) { ioerr = fail_set; return 0; }
    if (!file.there || strcmp(name, file.name)) { ioerr = ERROR_OBJECT_NOT_FOUND; return 0; }
    file.days = d->ds_Days; return 1;
}
static BPTR Lock(CONST_STRPTR n, LONG m) { (void)n; (void)m; return give(&file, 0); }
static void *AllocVec(size_t n, LONG f) { (void)f; return calloc(1, n); }
static void FreeVec(void *p) { free(p); }
static int fat;
static struct DosList volume;
static int Info(BPTR l, struct InfoData *i) { (void)l; volume.dol_misc.dol_volume.dol_DiskType = fat ? ID_FAT_DISK : 0x444f5300; i->id_VolumeNode = &volume; return 1; }
static int __get_default_file(int fd, long *h) { if (fd != 3) return -1; *h = (long)&file; return 0; }
#include "dates_aros.inc"

/* Set the time 77 on an open file, then close it, dated 99 by the handler. */
static int closed(int code_before) {
    struct rs_closing c;
    struct rs_kept_date *k = calloc(1, sizeof *k);
    k->handle = (long)&file; k->date.ds_Days = 77;
    rs_kept_put(k);
    assert(rs_kept_closing(3, &c) == 1);
    file.days = 99;
    if (code_before) fail_set = code_before;
    errno = 0;
    int rc = rs_kept_closed(&c);
    assert(locks == 0 && blocks == 0 && !current && !rs_kept_dates);
    return rc < 0 ? errno : 0;
}
static void reset(void) {
    memset(&file, 0, sizeof file); strcpy(file.name, "file"); file.there = 1;
    exclusive = fail_dup = fail_parent = fail_examine = fail_alloc = fail_set = sets = fat = 0; renamed[0] = 0; ioerr = 0;
}
int main(void) {
    for (int ex = 0; ex < 2; ex++) {
#define CASE reset(); exclusive = ex;
        CASE assert(closed(0) == 0 && file.days == 77);
        /* The file is gone: nothing to report. */
        CASE file.there = 0; assert(closed(0) == 0 && file.days == 99);
        /* Its name could not be had: that is no sign of a removed file, not
           even when DOS says "not found" itself. */
        CASE fail_parent = ERROR_OBJECT_NOT_FOUND; assert(closed(0) == ENOENT && sets == 0);
        CASE fail_examine = ERROR_OBJECT_NOT_FOUND; assert(closed(0) == ENOENT && sets == 0);
        CASE fail_examine = ERROR_SEEK_ERROR; assert(closed(0) == EIO && sets == 0);
        CASE fail_alloc = 1; assert(closed(0) == ENOMEM && sets == 0);
        /* The file refuses. */
        CASE assert(closed(ERROR_OBJECT_IN_USE) == EBUSY && file.days == 99);
        CASE assert(closed(ERROR_DISK_WRITE_PROTECTED) == EACCES);
        /* A directory on the way is missing: not the same as the file. */
        CASE assert(closed(ERROR_DIR_NOT_FOUND) == ENOENT);
        /* 106 bytes are certain, more may have been cut off. */
        CASE memset(file.name, 'n', 105); assert(closed(0) == 0 && file.days == 77);
        CASE memset(file.name, 'n', 107); assert(closed(0) == 0 && file.days == 77);
        CASE memset(file.name, 'n', 150); assert(closed(0) == ENAMETOOLONG && file.days == 99);
    }
    /* Renamed by another program between name and time. */
    reset(); strcpy(renamed, "other"); assert(closed(0) == 0 && file.days == 77 && sets == 2);
    return 0;
}
'''


class FileDates(unittest.TestCase):
    def build(self, *flags):
        with tempfile.TemporaryDirectory() as tmp:
            c, binary = Path(tmp) / 'dates.c', Path(tmp) / 'dates'
            c.write_text(DOS)
            built = subprocess.run(CC + [*flags, f'-I{CSRC}', str(c), '-o', str(binary)], capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)
            ran = subprocess.run([str(binary)], capture_output=True, text=True)
            self.assertEqual(ran.returncode, 0, ran.stderr)

    def test_mainline(self):
        self.build('-DRS_AROS_ABIV1')

    def test_abiv11(self):
        self.build()


if __name__ == '__main__':
    unittest.main()
