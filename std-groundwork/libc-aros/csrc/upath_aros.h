/* Path names of programs linked with -nix; see upath_aros.c. */
#ifndef RS_UPATH_AROS_H
#define RS_UPATH_AROS_H

#include <stddef.h>

/* Converts a Unix-form name to the AmigaDOS name posixc would use for it.
 * Returns 0, or -1 with errno ENAMETOOLONG when it does not fit in size,
 * which upath's length + 2 always does. */
int rs_upath_to_dos(const char *upath, char *buf, size_t size);

#endif
