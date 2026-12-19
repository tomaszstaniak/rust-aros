/* Unix-form path names to AmigaDOS ones, as posixc converts them.
 *
 * A program linked with -nix gets and gives Unix-form names through posixc
 * ("/RAM/dir/x", "..", "."), and posixc converts each name before it reaches
 * dos.library. Code of ours that calls dos.library directly (Lock, ReadLink,
 * the shell of std::process on ABIv1) must convert in the same way; posixc's
 * own converter, __path_u2a, is private to it.
 *
 * This is the conversion of __path_u2a in compiler/crt/posixc/__upath.c,
 * which is the same in mainline and in the ABIv11 sources (checked
 * 2026-12-19): leading slashes make the first part a volume ("/RAM/x" is
 * "RAM:x", "/" is ":"); ".." is the parent ("/" in DOS), "." is dropped,
 * repeated slashes are one; a few /dev names are DOS devices. Its blocking
 * of "/.attbin" and "/dev/urandom" is left out: those are checks of posixc's
 * own calls, not of the names.
 *
 * No AROS headers, so the host tests compile it (tests/test_upath.py). */
#include <errno.h>
#include <string.h>

#include "upath_aros.h"

static const struct { const char *unix_name, *dos_name; } rs_dev_names[] = {
    { "/dev/null", "NIL:" }, { "/dev/zero", "ZERO:" },
    { "/dev/stdin", "IN:" }, { "/dev/stdout", "OUT:" }, { "/dev/stderr", "ERR:" },
    { "/dev/", "DEV:" }, { "/dev", "DEV:" },
};

int rs_upath_to_dos(const char *path, char *buf, size_t size)
{
    size_t n = 0;
#define PUT(c) do { if (n + 1 >= size) { errno = ENAMETOOLONG; return -1; } buf[n++] = (c); } while (0)
    for (size_t i = 0; i < sizeof rs_dev_names / sizeof rs_dev_names[0]; i++)
        if (strcmp(path, rs_dev_names[i].unix_name) == 0) {
            size_t len = strlen(rs_dev_names[i].dos_name);
            if (len + 1 > size) { errno = ENAMETOOLONG; return -1; }
            memcpy(buf, rs_dev_names[i].dos_name, len + 1);
            return 0;
        }

    char sep = '\0';
    int makevol = 0;
    enum { S_START0, S_START, S_DOT1, S_DOT2, S_SLASH } state = S_START0;

    while (path[0] == '/') { path++; makevol = 1; }
    for (;;) {
        char ch = path[0];
        switch (state) {
        case S_START0:
            if (ch == '.') state = S_DOT1;
            else { state = S_START; continue; }
            break;
        case S_START:
            if (ch == '/') { sep = '/'; state = S_SLASH; }
            else if (ch == ':') { sep = ':'; state = S_SLASH; }
            else if (ch == '\0') goto done;
            else PUT(ch);
            break;
        case S_DOT1:
            if (ch == '\0') goto done;
            else if (ch == '.') state = S_DOT2;
            else if (ch == '/') { sep = '\0'; state = S_SLASH; }
            else { PUT('.'); PUT(ch); state = S_START; }
            break;
        case S_DOT2:
            if (ch == '/' || ch == '\0') { sep = '/'; state = S_SLASH; continue; }
            PUT('.'); PUT('.'); PUT(ch); state = S_START;
            break;
        case S_SLASH:
            if (ch != '/') {
                if (makevol) { makevol = 0; sep = ':'; }
                if (sep != '\0') PUT(sep);
                state = S_START0;
                continue;
            }
            break;
        }
        path++;
    }
done:
    if (makevol) PUT(':');
    if (n >= size) { errno = ENAMETOOLONG; return -1; }
    buf[n] = '\0';
    return 0;
#undef PUT
}
