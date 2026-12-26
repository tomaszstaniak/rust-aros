/* libc completion layer for Rust std on AROS.
 *
 * Three kinds of things live here:
 *  1. sockets: bsdsocket.library is called through its library base, which the
 *     C compiler handles; Rust just sees ordinary functions.
 *  2. *at() family: AROS has no directory file descriptors, so these are
 *     implemented for AT_FDCWD only and fail with ENOTSUP otherwise.
 *  3. unavailable process/filesystem operations: return -1/ENOSYS so that
 *     std's error paths engage instead of the link failing.
 *
 * RS_AROS_ABIV1 selects mainline AROS (x86_64 ABIv1). Its posixc already
 * provides openat/unlinkat/fstatat/fdopendir (with real directory
 * descriptors), pread, strerror_r, getpwuid_r and pthread_condattr_setclock;
 * those definitions are left to the system there. It lacks writev for files
 * (only net.lib's socket writev exists), fdatasync and
 * pthread_attr_getguardsize, which are supplied below. */
/* unlinkat and the other *at() declarations of mainline posixc are behind this. */
#ifdef RS_AROS_ABIV1
#define _GNU_SOURCE
#endif
#include "terminal_abi.h"
#include "upath_aros.h"
#include <errno.h>
#include <stdlib.h>
#include <stdarg.h>
#include <sys/ioctl.h>
#include <sys/resource.h>
#include <sys/uio.h>
#include <stdint.h>
#include <fcntl.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>
#include <sys/stat.h>
#include <sys/types.h>
#include <dirent.h>
#include <time.h>
#include <pthread.h>
#include <sys/socket.h>
#include <netinet/in.h>
#include <arpa/inet.h>
#include <netdb.h>
#include <proto/bsdsocket.h>
#include <bsdsocket/socketbasetags.h>
#include <aros/startup.h>
#include <aros/symbolsets.h>
#include <workbench/startup.h>
#include <proto/dos.h>
#include <proto/exec.h>
#include <limits.h>
#include <dos/dosextens.h>
#include <exec/memory.h>
#include <devices/timer.h>
#include <arpa/inet.h>

/* The selected v11 CRT shares its path-conversion buffer and descriptor array.
 * open/close explicitly exclude threaded use. Serialize Rust's filesystem entry
 * points (including descriptor allocation), preserving errno across unlocking.
 * Blocking reads/writes do not hold this gate; callers synchronize shared files. */
static pthread_mutex_t rs_fs_mutex = PTHREAD_MUTEX_INITIALIZER;
#define RS_FS(type, bad, call) do { \
    int lock_error = pthread_mutex_lock(&rs_fs_mutex); \
    if (lock_error) { errno = lock_error; return (bad); } \
    type result = (call); int saved_error = errno; \
    pthread_mutex_unlock(&rs_fs_mutex); errno = saved_error; return result; \
} while (0)

#define AT_FDCWD_AROS (-100)
#ifdef RS_AROS_ABIV1
#define RS_AT_SYMLINK_NOFOLLOW 2
#else
#define RS_AT_SYMLINK_NOFOLLOW 0x100
#endif
int rs_fs_lstat(const char *p, struct stat *s);
#define ENOSYS_RET  do { errno = ENOSYS; return -1; } while (0)

/* --- sockets ------------------------------------------------------------ */
#include "socket_aros.inc"

/* --- flock ----------------------------------------------------------------
 * posixc's flock() is a named exec SignalSemaphore per file path, "FLOCK(path)"
 * (both SDKs: compiler/crt/posixc/flock.c). That differs from POSIX in three
 * ways that this layer covers for Rust's File::lock family:
 *  - a semaphore nests for its owner task, so a second descriptor of the same
 *    file in the same task got the lock again instead of EWOULDBLOCK;
 *  - LOCK_UN releases the semaphore whoever calls it (its documented BUG),
 *    and on a descriptor without a lock it releases one it does not hold;
 *  - neither close() nor program exit releases a lock: a program that ends
 *    holding one leaves the file locked until posixc.library is expunged.
 * Entries record descriptor, mode, owner task and the semaphore's path. Only
 * the owner task may unlock (others get EPERM, the semaphore would otherwise
 * be released by a non-owner). close() by the owner unlocks first; the exit
 * code releases what the main task still holds. A lock still held by another
 * task (a thread) at its close or at exit cannot be released safely and stays. */
#include <sys/file.h>
#define RS_FLOCKS 64
struct rs_flock { int fd, mode; struct Task *owner; char *name; };
static struct rs_flock rs_flocks[RS_FLOCKS];
static pthread_mutex_t rs_flock_mutex = PTHREAD_MUTEX_INITIALIZER;
extern int flock(int fd, int operation);

static char *rs_flock_name(int fd) {
    long handle = 0;
    if (__get_default_file(fd, &handle) < 0 || !handle) return NULL;
    char *name = malloc(1024);
    if (name && !NameFromFH((BPTR)handle, (STRPTR)name, 1024)) { free(name); name = NULL; }
    return name;
}
static struct rs_flock *rs_flock_find(int fd) {
    for (int i = 0; i < RS_FLOCKS; i++) if (rs_flocks[i].name && rs_flocks[i].fd == fd) return &rs_flocks[i];
    return NULL;
}
static void rs_flock_drop(struct rs_flock *e) { free(e->name); e->name = NULL; e->fd = -1; }

int rs_flock(int fd, int op) {
    int base = op & ~LOCK_NB;
    if (base != LOCK_SH && base != LOCK_EX && base != LOCK_UN) { errno = EINVAL; return -1; }
    struct Task *me = FindTask(NULL);
    pthread_mutex_lock(&rs_flock_mutex);
    struct rs_flock *held = rs_flock_find(fd);
    if (held && held->owner != me) { pthread_mutex_unlock(&rs_flock_mutex); errno = EPERM; return -1; }
    if (base == LOCK_UN || held) {
        int rc = 0;
        if (held && (base == LOCK_UN || held->mode != base)) {
            /* Conversion is unlock + lock, which POSIX permits to be non-atomic. */
            rc = flock(fd, LOCK_UN);
            if (rc == 0) rs_flock_drop(held);
        }
        pthread_mutex_unlock(&rs_flock_mutex);
        if (rc != 0 || base == LOCK_UN || (held && held->name)) return rc;
        pthread_mutex_lock(&rs_flock_mutex);
    }
    char *name = rs_flock_name(fd);
    if (!name) { pthread_mutex_unlock(&rs_flock_mutex); errno = EBADF; return -1; }
    for (int i = 0; i < RS_FLOCKS; i++) {
        struct rs_flock *e = &rs_flocks[i];
        if (e->name && e->owner == me && strcmp(e->name, name) == 0 &&
            (base == LOCK_EX || e->mode == LOCK_EX)) {
            pthread_mutex_unlock(&rs_flock_mutex); free(name);
            errno = (op & LOCK_NB) ? EWOULDBLOCK : EDEADLK; return -1;
        }
    }
    struct rs_flock *slot = NULL;
    for (int i = 0; i < RS_FLOCKS && !slot; i++) if (!rs_flocks[i].name) slot = &rs_flocks[i];
    if (!slot) { pthread_mutex_unlock(&rs_flock_mutex); free(name); errno = ENOLCK; return -1; }
    slot->name = name; slot->fd = -2; slot->owner = me; /* reserved while waiting */
    pthread_mutex_unlock(&rs_flock_mutex);
    int rc = flock(fd, op);
    int error = errno;
    pthread_mutex_lock(&rs_flock_mutex);
    if (rc == 0) { slot->fd = fd; slot->mode = base; } else rs_flock_drop(slot);
    pthread_mutex_unlock(&rs_flock_mutex);
    errno = error;
    return rc;
}
static void rs_flock_close(int fd) {
    pthread_mutex_lock(&rs_flock_mutex);
    struct rs_flock *e = rs_flock_find(fd);
    if (e) {
        if (e->owner == FindTask(NULL) && flock(fd, LOCK_UN) == 0) rs_flock_drop(e);
        else e->fd = -3; /* held by another task: the number may be reused */
    }
    pthread_mutex_unlock(&rs_flock_mutex);
}
static void rs_flock_exit(void) {
    struct Task *me = FindTask(NULL);
    for (int i = 0; i < RS_FLOCKS; i++)
        if (rs_flocks[i].name && rs_flocks[i].owner == me && rs_flocks[i].fd >= 0 &&
            flock(rs_flocks[i].fd, LOCK_UN) == 0)
            rs_flock_drop(&rs_flocks[i]);
}
ADD2EXIT(rs_flock_exit, 10);

#ifdef RS_AROS_ABIV1
/* A thread cancelled inside a condition wait leaves through pthread_exit
 * with the mutex locked again, as POSIX says, and Rust has no cleanup
 * handler to release it. pthread cancels every waiting thread when the
 * program ends, so the second idle worker of a pool then blocked on that
 * mutex and the program never ended. Release the mutex on cancellation. */
static void rs_cond_cancelled(void *mutex) { pthread_mutex_unlock(mutex); }
int rs_cond_wait(pthread_cond_t *c, pthread_mutex_t *m) {
    pthread_cleanup_push(rs_cond_cancelled, m);
    int r = pthread_cond_wait(c, m);
    pthread_cleanup_pop(0);
    return r;
}
int rs_cond_timedwait(pthread_cond_t *c, pthread_mutex_t *m, const struct timespec *t) {
    pthread_cleanup_push(rs_cond_cancelled, m);
    int r = pthread_cond_timedwait(c, m, t);
    pthread_cleanup_pop(0);
    return r;
}
#endif
/* Rust bindings call these dispatchers; C SDK file calls remain untouched. */
#ifdef RS_AROS_ABIV1
#include "stream_aros.h"
#define RS_STREAM(fd, call) do { if (rs_stream_tagged(fd)) return (call); } while (0)
#else
#define RS_STREAM(fd, call) do { } while (0)
#endif
/* File times and closing. Handlers date a file when a handle that wrote to it
 * is closed, so a time set with futimens before would be lost. It is kept here
 * with the DOS handle and set again after the last descriptor of that handle
 * is closed: by close, by dup2 onto it, or at the end of the program. A later
 * write or truncation that changed something makes it void.
 *
 * Looking a time up, closing and setting it again is one step under
 * rs_fs_mutex, as every descriptor is made and closed under it; otherwise two
 * descriptors closed at once could each take the other for the last. The list
 * has its own mutex, taken inside, because writes do not hold rs_fs_mutex. */
struct rs_kept_date { struct rs_kept_date *next; long handle; struct DateStamp date; };
static struct rs_kept_date *rs_kept_dates;
static pthread_mutex_t rs_kept_mutex = PTHREAD_MUTEX_INITIALIZER;
static int rs_set_file_date(const char *dos, const struct DateStamp *ds);

static long rs_file_handle(int fd) {
    int saved = errno;
    long handle = 0;
    if (__get_default_file(fd, &handle) < 0) handle = 0;
    errno = saved;
    return handle;
}
/* The kept time of a descriptor's handle, taken off the list. */
static struct rs_kept_date *rs_kept_take(int fd) {
    if (!__atomic_load_n(&rs_kept_dates, __ATOMIC_ACQUIRE)) return NULL;
    long handle = rs_file_handle(fd);
    struct rs_kept_date *found = NULL;
    if (!handle) return NULL;
    pthread_mutex_lock(&rs_kept_mutex);
    for (struct rs_kept_date **at = &rs_kept_dates; *at; at = &(*at)->next)
        if ((*at)->handle == handle) {
            found = *at;
            __atomic_store_n(at, found->next, __ATOMIC_RELEASE);
            break;
        }
    pthread_mutex_unlock(&rs_kept_mutex);
    return found;
}
/* Back on the list, unless a newer time of the same handle is there. */
static void rs_kept_put(struct rs_kept_date *k) {
    struct rs_kept_date *newer;
    if (!k) return;
    pthread_mutex_lock(&rs_kept_mutex);
    for (newer = rs_kept_dates; newer && newer->handle != k->handle; newer = newer->next) ;
    if (!newer) {
        k->next = rs_kept_dates;
        __atomic_store_n(&rs_kept_dates, k, __ATOMIC_RELEASE);
    }
    pthread_mutex_unlock(&rs_kept_mutex);
    if (newer) free(k);
}
/* Ends a change that began with rs_kept_take: a failed or empty one leaves
 * the time as it was. */
static void rs_kept_changed(struct rs_kept_date *k, int changed) {
    int saved = errno;
    if (changed) free(k); else rs_kept_put(k);
    errno = saved;
}
/* A handle that has just been opened has no time yet: one found was left by a
 * descriptor that C code closed past these functions. */
static int rs_kept_opened(int fd) {
    if (fd >= 0) free(rs_kept_take(fd));
    return fd;
}
static int rs_descriptors(void) {
    struct rlimit slots;
    return getrlimit(RLIMIT_NOFILE, &slots) == 0 ? (int)slots.rlim_cur : 0;
}
struct rs_closing { struct rs_kept_date *kept; BPTR lock; char name[1024]; };
/* Before the descriptor goes; 0 when there is nothing to do afterwards. The
 * lock keeps hold of the file itself, which may have another name by now, or
 * another file its old name. A handle opened exclusively has only its name. */
static int rs_kept_closing(int fd, struct rs_closing *c) {
    c->kept = rs_kept_take(fd);
    if (!c->kept) return 0;
    for (int other = 0, n = rs_descriptors(); other < n; other++)
        if (other != fd && rs_file_handle(other) == c->kept->handle) {
            rs_kept_put(c->kept);
            return 0;
        }
    c->name[0] = 0;
    c->lock = DupLockFromFH((BPTR)c->kept->handle);
    if (!c->lock && !NameFromFH((BPTR)c->kept->handle, (STRPTR)c->name, sizeof c->name)) c->name[0] = 0;
    return 1;
}
/* After it: 0, or -1 with errno when the file is there but refuses its time. */
static int rs_kept_closed(struct rs_closing *c) {
    int rc = 0;
    if (c->lock && !NameFromLock(c->lock, (STRPTR)c->name, sizeof c->name)) c->name[0] = 0;
    if (c->name[0]) rc = rs_set_file_date(c->name, &c->kept->date);
    if (c->lock) UnLock(c->lock);
    if (rc < 0 && errno == ENOENT) rc = 0; /* removed since */
    free(c->kept);
    return rc;
}
int rs_fd_close(int fd) {
    RS_STREAM(fd, rs_stream_close(fd));
    if (rs_socket_tagged(fd)) return rs_closesocket(fd);
    rs_flock_close(fd);
    int saved = errno, lock_error = pthread_mutex_lock(&rs_fs_mutex);
    if (lock_error) { errno = lock_error; return -1; }
    struct rs_closing c;
    int kept = rs_kept_closing(fd, &c);
    int rc = close(fd);
    if (rc < 0) saved = errno;
    /* The descriptor is closed either way, as on other systems when close
     * reports what could not be written. */
    if (kept && rs_kept_closed(&c) < 0 && rc == 0) { rc = -1; saved = errno; }
    pthread_mutex_unlock(&rs_fs_mutex);
    errno = saved;
    return rc;
}
/* Files a program leaves open are closed by the C library after this. */
static void rs_kept_exit(void) {
    if (!rs_kept_dates || pthread_mutex_trylock(&rs_fs_mutex) != 0) return;
    pthread_mutex_unlock(&rs_fs_mutex);
    for (int fd = 0, n = rs_descriptors(); fd < n && rs_kept_dates; fd++) {
        struct rs_kept_date *k = rs_kept_take(fd);
        if (k) { rs_kept_put(k); rs_fd_close(fd); }
    }
}
ADD2EXIT(rs_kept_exit, 11);
int rs_fd_ftruncate(int fd, off_t length) {
    struct rs_kept_date *k = rs_kept_take(fd);
    int rc = ftruncate(fd, length);
    rs_kept_changed(k, rc == 0);
    return rc;
}
long rs_fd_read(int fd, void *b, size_t n) { RS_STREAM(fd, rs_stream_read(fd, b, n)); return rs_socket_tagged(fd) ? rs_recv(fd, b, n, 0) : read(fd, b, n); }
long rs_fd_write(int fd, const void *b, size_t n) {
    RS_STREAM(fd, rs_stream_write(fd, b, n));
    if (rs_socket_tagged(fd)) return rs_send(fd, b, n, 0);
    struct rs_kept_date *k = rs_kept_take(fd);
    long rc = write(fd, b, n);
    rs_kept_changed(k, rc > 0);
    return rc;
}
/* Descriptor-based geometry, also from worker threads. Public packet layout:
 * AROS PR #1763, head 4fd9618699101fa6425146d7d0c0eb7767fe23cf,
 * compiler/include/dos/consoleinfo.h (version 1, still proposed upstream).
 * Fixed-width local definitions let older SDKs build without that header.
 * Older Limpet uses the frozen XtyControl v1 presentation query (operation
 * 13). Neither path exposes handler-owned pointers. In particular, never
 * interpret ACTION_DISK_INFO.id_InUse: it may be a count, not an IOStdReq.
 */
static int rs_console_size(int fd, struct winsize *ws) {
    struct {
        uint32_t size, version, columns, rows, width, height;
    } geometry = {0};
    struct {
        uint32_t version, operation, reserved[2], values[12];
    } presentation = {1, 13, {0, 0}, {0}};
    _Static_assert(sizeof geometry == 24, "ConsoleGeometry wire size");
    _Static_assert(sizeof presentation == 64, "XtyControl wire size");
    struct winsize result;
    long handle = 0;
    if (!ws) { errno = EFAULT; return -1; }
    if (__get_default_file(fd, &handle) < 0 || !handle) { errno = EBADF; return -1; }
    BPTR file = (BPTR)handle;
    struct FileHandle *fh = BADDR(file);
    if (!IsInteractive(file) || !fh || !fh->fh_Type) { errno = ENOTTY; return -1; }
    /* Arg1 is fh_Arg1, not the BPTR; Arg3 is capacity, Arg4 is version. */
    SIPTR answer = DoPkt((struct MsgPort *)fh->fh_Type, 0x434f4e47L,
                        fh->fh_Arg1, (SIPTR)&geometry, sizeof geometry, 1, 0);
    if (answer == DOSTRUE) {
        if (geometry.size != sizeof geometry || geometry.version != 1 ||
            !geometry.columns || !geometry.rows) {
            errno = ENOTTY; return -1;
        }
    } else {
        /* Only absence of the public operation permits a legacy query.
         * A malformed success or another DOS failure is not negotiable. */
        if (answer != DOSFALSE || IoErr() != ERROR_ACTION_NOT_KNOWN) { errno = ENOTTY; return -1; }
        if (DoPkt((struct MsgPort *)fh->fh_Type, 0x58545901L, fh->fh_Arg1,
                  (SIPTR)&presentation, sizeof presentation, 0x58545931L, 0) != DOSTRUE ||
            presentation.version != 1 || presentation.operation != 13 ||
            presentation.reserved[0] != 0x58545931L || presentation.reserved[1] ||
            !(presentation.values[0] & 8) || !presentation.values[4] ||
            !presentation.values[5]) {
            errno = ENOTTY; return -1;
        }
        /* Unknown bits and future values are deliberately ignored.
         * This protocol reports cells only; pixel dimensions stay zero. */
        geometry.width = geometry.height = 0;
        geometry.rows = presentation.values[4];
        geometry.columns = presentation.values[5];
    }
    if (geometry.rows > USHRT_MAX || geometry.columns > USHRT_MAX ||
        geometry.width > USHRT_MAX || geometry.height > USHRT_MAX) {
        errno = EOVERFLOW; return -1;
    }
    memset(&result, 0, sizeof result);
    result.ws_row = (unsigned short)geometry.rows;
    result.ws_col = (unsigned short)geometry.columns;
    result.ws_xpixel = (unsigned short)geometry.width;
    result.ws_ypixel = (unsigned short)geometry.height;
    *ws = result;
    return 0;
}

int rs_fd_ioctl(int fd, unsigned long request, ...) {
#ifdef RS_AROS_ABIV1
    if (rs_stream_tagged(fd)) {
        if ((uint32_t)request == (uint32_t)FIOCLEX || (uint32_t)request == (uint32_t)FIONCLEX) return 0;
        if ((uint32_t)request != (uint32_t)FIONBIO) { errno = ENOTTY; return -1; }
        va_list sp; va_start(sp, request); int *on = va_arg(sp, int *); va_end(sp);
        rs_stream_set_nonblock(fd, *on); return 0;
    }
#endif
    if ((uint32_t)request == (uint32_t)FIOCLEX || (uint32_t)request == (uint32_t)FIONCLEX) {
        int flags = (uint32_t)request == (uint32_t)FIOCLEX ? FD_CLOEXEC : 0;
        if (!rs_socket_tagged(fd)) { RS_FS(int, -1, fcntl(fd, F_SETFD, flags)); }
        SOCKET_FD(fd); slot->fdflags = flags; return 0;
    }
    /* Other zero-sized requests have no supported contract here. Do not read
       a nonexistent variadic argument to reject one. */
    if (IOCPARM_LEN(request) == 0) { errno = ENOTTY; return -1; }
    va_list ap; va_start(ap, request); void *arg = va_arg(ap, void *); va_end(ap);
    if (!rs_socket_tagged(fd) && (uint32_t)request == (uint32_t)TIOCGWINSZ) return rs_console_size(fd, arg);
    if (!rs_socket_tagged(fd)) return ioctl(fd, (int)request, arg);
    SOCKET_FD(fd);
    /* IoctlSocket's AROS library boundary expects a canonical LONG request,
       including sign extension for _IOW requests such as FIONBIO. */
    LONG command = (LONG)(int32_t)(uint32_t)request;
    int rc = rs_net_result(net, IoctlSocket(raw, command, arg));
    if (rc == 0 && (uint32_t)request == (uint32_t)FIONBIO)
        slot->status = O_RDWR | (*(int *)arg ? O_NONBLOCK : 0);
    return rc;
}
#ifndef RS_AROS_ABIV1
/* The ABIv11 C library knows F_DUPFD but answers F_DUPFD_CLOEXEC (std's
 * File::try_clone) with EINVAL: duplicate, then mark the copy. */
static int rs_dupfd_cloexec(int fd, int min) {
    /* Its F_DUPFD does not reject a negative minimum (POSIX: EINVAL). */
    if (min < 0) { errno = EINVAL; return -1; }
    int copy = fcntl(fd, F_DUPFD, min);
    if (copy >= 0 && fcntl(copy, F_SETFD, FD_CLOEXEC) < 0) { int e = errno; close(copy); errno = e; return -1; }
    return copy;
}
#endif
int rs_fd_fcntl(int fd, int cmd, ...) {
    if (cmd < F_DUPFD || cmd > F_SETFL) { errno = EINVAL; return -1; }
    int arg = 0;
    if (cmd != F_GETFD && cmd != F_GETFL) {
        va_list ap; va_start(ap, cmd); arg = va_arg(ap, int); va_end(ap);
    }
#ifdef RS_AROS_ABIV1
    if (rs_stream_tagged(fd)) {
        switch (cmd) {
        case F_GETFD: case F_SETFD: return 0;
        case F_GETFL: return ((fd & 1) ? O_WRONLY : O_RDONLY) | (rs_stream_get_nonblock(fd) ? O_NONBLOCK : 0);
        case F_SETFL: rs_stream_set_nonblock(fd, !!(arg & O_NONBLOCK)); return 0;
        default: errno = ENOTSUP; return -1;
        }
    }
#endif
    if (!rs_socket_tagged(fd)) {
        if (cmd == F_GETFD || cmd == F_GETFL) { RS_FS(int, -1, fcntl(fd, cmd)); }
#ifndef RS_AROS_ABIV1
        if (cmd == F_DUPFD_CLOEXEC) { RS_FS(int, -1, rs_dupfd_cloexec(fd, arg)); }
#endif
        RS_FS(int, -1, fcntl(fd, cmd, arg));
    }
    SOCKET_FD(fd);
    switch (cmd) {
    case F_GETFD: return slot->fdflags;
    case F_SETFD:
        if (arg & ~FD_CLOEXEC) { errno = EINVAL; return -1; }
        slot->fdflags = arg; return 0;
    case F_GETFL: return slot->status;
    case F_SETFL: {
        if (arg & ~(O_RDWR | O_NONBLOCK)) { errno = ENOTSUP; return -1; }
        int nonblocking = !!(arg & O_NONBLOCK);
        return rs_fd_ioctl(fd, (unsigned long)FIONBIO, &nonblocking);
    }
    default: errno = ENOTSUP; return -1;
    }
}
/* Socket and pipe-end descriptors are ours, not the C library's: answer
 * fstat and isatty for them here instead of passing an unknown number on. */
int rs_fd_fstat(int fd, struct stat *st) {
#ifdef RS_AROS_ABIV1
    if (rs_stream_tagged(fd)) {
        if (!rs_stream_open(fd)) return -1;
        memset(st, 0, sizeof *st); st->st_mode = S_IFIFO | S_IRUSR | S_IWUSR; return 0;
    }
#endif
    if (rs_socket_tagged(fd)) {
        if (!rs_socket_slot(fd)) return -1;
        memset(st, 0, sizeof *st); st->st_mode = S_IFSOCK | S_IRUSR | S_IWUSR; return 0;
    }
    RS_FS(int, -1, fstat(fd, st));
}
int rs_fd_isatty(int fd) {
#ifdef RS_AROS_ABIV1
    if (rs_stream_tagged(fd)) { if (rs_stream_open(fd)) errno = ENOTTY; return 0; }
#endif
    if (rs_socket_tagged(fd)) { if (rs_socket_slot(fd)) errno = ENOTTY; return 0; }
    return isatty(fd);
}
int rs_fd_dup(int fd) {
    RS_STREAM(fd, (errno = ENOTSUP, -1));
    if (!rs_socket_tagged(fd)) { RS_FS(int, -1, dup(fd)); }
    errno = ENOTSUP; return -1;
}
/* dup2 closes the target, which may be the last descriptor of its file. */
static int rs_dup2_file(int fd, int target) {
    struct rs_closing c;
    int kept = fd != target && rs_file_handle(fd) && rs_kept_closing(target, &c);
    int rc = dup2(fd, target), saved = errno;
    if (kept && rc >= 0) rs_kept_closed(&c); /* dup2 has no way to report it */
    else if (kept) { rs_kept_put(c.kept); if (c.lock) UnLock(c.lock); }
    errno = saved;
    return rc;
}
int rs_fd_dup2(int fd, int target) {
    RS_STREAM(fd, (errno = ENOTSUP, -1));
    if (!rs_socket_tagged(fd) && !rs_socket_tagged(target)) { RS_FS(int, -1, rs_dup2_file(fd, target)); }
    errno = ENOTSUP; return -1;
}
int socketpair(int d, int t, int p, int sv[2])                       { (void)d;(void)t;(void)p;(void)sv; ENOSYS_RET; }

/* --- *at family, AT_FDCWD only ------------------------------------------ */
#define ATCHECK(fd) if ((fd) != AT_FDCWD_AROS) { errno = ENOTSUP; return -1; }
#ifndef RS_AROS_ABIV1
int openat(int fd, const char *p, int fl, ...) {
    ATCHECK(fd);
    mode_t m = 0;
    if (fl & O_CREAT) { __builtin_va_list ap; __builtin_va_start(ap, fl); m = (mode_t)__builtin_va_arg(ap, int); __builtin_va_end(ap); }
    return open(p, fl, m);
}
int unlinkat(int fd, const char *p, int flags)                        { ATCHECK(fd); return (flags & 0x200 /*AT_REMOVEDIR*/) ? rmdir(p) : unlink(p); }
#endif
int mkdirat(int fd, const char *p, mode_t m)                          { ATCHECK(fd); return mkdir(p, m); }
int linkat(int f1, const char *a, int f2, const char *b, int fl)      { ATCHECK(f1); ATCHECK(f2); (void)fl; return link(a, b); }
int renameat(int f1, const char *a, int f2, const char *b)            { ATCHECK(f1); ATCHECK(f2); return rename(a, b); }
#ifndef RS_AROS_ABIV1
int fstatat(int fd, const char *p, struct stat *st, int fl)           { ATCHECK(fd); return (fl & 0x100 /*AT_SYMLINK_NOFOLLOW*/) ? lstat(p, st) : stat(p, st); }
#endif
#ifndef RS_AROS_ABIV1
/* The ABIv11 C library lacks it. Both clocks count in microseconds. */
int clock_getres(clockid_t clock, struct timespec *res) {
    if (clock != CLOCK_REALTIME && clock != CLOCK_MONOTONIC) { errno = EINVAL; return -1; }
    if (res) { res->tv_sec = 0; res->tv_nsec = 1000; }
    return 0;
}
#endif
#ifndef RS_AROS_ABIV1
/* The ABIv11 SDK declares these only in aros/posixc/stdlib.h, which its
 * stdlib.h does not include. Undeclared, realpath's pointer result would be
 * truncated to int. */
int posix_memalign(void **memptr, size_t alignment, size_t size);
char *realpath(const char *restrict path, char *restrict resolved);
DIR *fdopendir(int fd)                                                { (void)fd; errno = ENOTSUP; return NULL; }

/* --- odds and ends std links against ------------------------------------ */
int strerror_r(int e, char *b, size_t n) { const char *m = strerror(e); if (!m) return EINVAL; strncpy(b, m, n); if (n) b[n - 1] = 0; return 0; }
#else
/* Declared only under some feature macros in the mainline headers. */
int posix_memalign(void **memptr, size_t alignment, size_t size);
/* No unbuffered data is kept by posixc; fsync is the strongest request. */
int fdatasync(int fd) { return fsync(fd); }
/* pthread.library has no guard pages and no getter for them. */
int pthread_attr_getguardsize(const pthread_attr_t *a, size_t *s) { (void)a; if (!s) return EINVAL; *s = 0; return 0; }
#endif
/* --- memory mapping ------------------------------------------------------
 * AROS has no MMU-backed mapping. Anonymous maps become plain allocations,
 * and a read-only file map is satisfied by reading the range into memory.
 * That is correct for readers (search tools, parsers, loaders) but it is NOT
 * a real mapping: a shared writable file map would have to write changes back,
 * so it is refused rather than silently losing them. mprotect is likewise
 * refused for anything that asks for real protection, so nothing can mistake
 * this for memory safety it does not have. */
#define RS_PROT_READ   1
#define RS_PROT_WRITE  2
#define RS_MAP_SHARED  1
#define RS_MAP_ANON    0x1000
#define RS_MAP_FAILED  ((void *)-1)
#define RS_MAP_GRANULE 4096

long pread(int fd, void *b, size_t n, off_t off);   /* defined below */

struct rs_map { void *addr; size_t len; };
static struct rs_map rs_maps[64];
static pthread_mutex_t rs_maps_lock = PTHREAD_MUTEX_INITIALIZER;

void *mmap(void *hint, size_t len, int prot, int flags, int fd, off_t off) {
    (void)hint;
    if (len == 0) { errno = EINVAL; return RS_MAP_FAILED; }
    int anon = (flags & RS_MAP_ANON) || fd < 0;
    if (!anon && (prot & RS_PROT_WRITE) && (flags & RS_MAP_SHARED)) {
        errno = ENOTSUP;                 /* would have to write back; we cannot */
        return RS_MAP_FAILED;
    }
    void *p = NULL;
    if (posix_memalign(&p, RS_MAP_GRANULE, len) != 0 || !p) { errno = ENOMEM; return RS_MAP_FAILED; }
    if (anon) {
        memset(p, 0, len);
    } else {
        size_t got = 0;
        while (got < len) {
            long n = pread(fd, (char *)p + got, len - got, off + (off_t)got);
            if (n < 0) { free(p); return RS_MAP_FAILED; }
            if (n == 0) { memset((char *)p + got, 0, len - got); break; }
            got += (size_t)n;
        }
    }
    pthread_mutex_lock(&rs_maps_lock);
    int slot = -1;
    for (int i = 0; i < 64; i++) if (!rs_maps[i].addr) { slot = i; break; }
    if (slot >= 0) { rs_maps[slot].addr = p; rs_maps[slot].len = len; }
    pthread_mutex_unlock(&rs_maps_lock);
    if (slot < 0) { free(p); errno = ENOMEM; return RS_MAP_FAILED; }
    return p;
}

int munmap(void *addr, size_t len) {
    (void)len;
    pthread_mutex_lock(&rs_maps_lock);
    int found = 0;
    for (int i = 0; i < 64; i++) if (rs_maps[i].addr == addr) { rs_maps[i].addr = NULL; found = 1; break; }
    pthread_mutex_unlock(&rs_maps_lock);
    if (!found) { errno = EINVAL; return -1; }
    free(addr);
    return 0;
}

/* Only the no-op direction is honest: asking for fewer permissions than we
 * can enforce is fine, asking for real protection is not. */
int mprotect(void *addr, size_t len, int prot) {
    (void)addr; (void)len;
    if (prot & ~(RS_PROT_READ | RS_PROT_WRITE)) { errno = ENOTSUP; return -1; }
    return 0;
}
/* Nothing is pageable, so locking is a no-op that cannot be wrong. */
int mlock(const void *addr, size_t len)       { (void)addr;(void)len; return 0; }
int munlock(const void *addr, size_t len)     { (void)addr;(void)len; return 0; }
int msync(void *addr, size_t len, int flags)  { (void)addr;(void)len;(void)flags; return 0; }
int madvise(void *addr, size_t len, int adv)  { (void)addr;(void)len;(void)adv; return 0; }
long sysconf_pagesize(void)                   { return RS_MAP_GRANULE; }
/* memmap2 uses this value to reconstruct the original address at Drop.
 * The old SDK has no page-size answer. Report the copy-map granule through
 * Rust's private boundary; preserve SDK semantics for every other selector. */
long rs_sysconf(int name) {
    if (name == _SC_PAGESIZE || name == _SC_PAGE_SIZE) return sysconf_pagesize();
    return sysconf(name);
}

/* --- not available on AROS ---------------------------------------------- */
/* fork is provided in Rust as a direct alias of vfork: vfork returns twice into
 * the SAME stack frame, so it must not go through a wrapper function that
 * returns (the child would then run on a frame the parent has already left). */
int chroot(const char *p)                                             { (void)p; ENOSYS_RET; }
int mkfifo(const char *p, mode_t m)                                   { (void)p;(void)m; ENOSYS_RET; }
int killpg(pid_t g, int s)                                            { (void)g;(void)s; ENOSYS_RET; }
int setpgid(pid_t a, pid_t b)                                         { (void)a;(void)b; ENOSYS_RET; }
int setgroups(int n, const gid_t *g)                                  { (void)n;(void)g; ENOSYS_RET; }
int lchown(const char *p, uid_t u, gid_t g)                           { return chown(p, u, g); }
/* Returning success here would be a lie with teeth: callers then compute
 * deadlines against a clock the condvar does not use, and timed waits never
 * fire. Fail honestly instead. */
#ifndef RS_AROS_ABIV1
int pthread_condattr_setclock(pthread_condattr_t *a, clockid_t c)     { (void)a;(void)c; errno = ENOTSUP; return ENOTSUP; }
int getpwuid_r(uid_t u, void *pw, char *b, size_t n, void **r)        { (void)u;(void)pw;(void)b;(void)n; *r = NULL; return ENOENT; }
#endif

/* poll over select: enough for std's connect_timeout and friends */
struct rs_pollfd { int fd; short events; short revents; };

/* One console or file descriptor waiting for input, no sockets: what a
 * terminal program's event loop asks for. WaitForChar waits inside the
 * console handler, so an idle wait costs one packet per slice instead of a
 * wake-up per poll. WaitSelect cannot take DOS handles, so a set mixing them
 * with sockets stays unsupported. */
#define RS_WAIT_SLICE_US 1000000L
static int rs_poll_handle(struct rs_pollfd *p, int timeout) {
    long handle = 0;
    p->revents = 0;
    if (p->events & ~0x5) { errno = ENOTSUP; return -1; }
    if (__get_default_file(p->fd, &handle) < 0 || !handle) { p->revents = 0x20; return 1; }
    BPTR file = (BPTR)handle;
    if (!IsInteractive(file)) {
        /* Files are always ready, as POSIX defines it for regular files. */
        p->revents = p->events & 0x5;
        return p->revents ? 1 : 0;
    }
    if (p->events & 0x4) p->revents |= 0x4; /* console writes do not block */
    if (!(p->events & 0x1)) return p->revents ? 1 : 0;
    if (p->revents) timeout = 0;
    for (;;) {
        long slice = timeout < 0 || timeout >= RS_WAIT_SLICE_US / 1000 ? RS_WAIT_SLICE_US : (long)timeout * 1000;
        if (WaitForChar(file, slice)) { p->revents |= 0x1; return 1; }
        if (IoErr()) { p->revents |= 0x8; return 1; }
        if (timeout >= 0) {
            timeout -= (int)(slice / 1000);
            if (timeout <= 0) return p->revents ? 1 : 0;
        }
    }
}

int poll(struct rs_pollfd *fds, unsigned long n, int timeout) {
    if (n && !fds) { errno = EFAULT; return -1; }
    {
        unsigned long handles = 0, sockets = 0, last = 0;
        for (unsigned long i = 0; i < n; i++) {
            if (fds[i].fd < 0) continue;
            if (rs_socket_tagged(fds[i].fd)) sockets++; else { handles++; last = i; }
        }
        if (handles && sockets) { errno = ENOTSUP; return -1; }
        if (handles > 1) { errno = ENOTSUP; return -1; }
        if (handles == 1) {
            for (unsigned long i = 0; i < n; i++) fds[i].revents = 0;
            return rs_poll_handle(&fds[last], timeout);
        }
    }
    NEEDSOCK;
    struct rs_socket_set r = {0}, w = {0}, e = {0};
    int max = -1, invalid = 0;
    for (unsigned long i = 0; i < n; i++) {
        fds[i].revents = 0;
        if (fds[i].fd < 0) continue;
        struct rs_socket_slot *slot = rs_socket_slot(fds[i].fd);
        if (!slot) { fds[i].revents = 0x20; invalid++; continue; }
        if (slot->net != net) { errno = ENOTSUP; return -1; }
        int raw = slot->raw;
        /* This adapter accepts socket IN/OUT readiness only. An empty
           mask leaves a registered socket idle, as used by edge-triggered
           selectors until they rearm it. */
        if (fds[i].events & ~0x5) { errno = ENOTSUP; return -1; }
        if (fds[i].events & 0x1) FD_SET(raw, RS_SET(r));
        if (fds[i].events & 0x4) FD_SET(raw, RS_SET(w));
        if (raw > max) max = raw;
    }
    if (invalid) timeout = 0;
    struct timeval tv; tv.tv_sec = timeout / 1000; tv.tv_usec = (timeout % 1000) * 1000;
    int rc = rs_net_result(net, WaitSelect(max + 1, RS_SET(r), RS_SET(w), RS_SET(e), timeout < 0 ? NULL : &tv, NULL));
    if (rc < 0) return -1;
    int cnt = invalid;
    for (unsigned long i = 0; i < n; i++) {
        if (fds[i].fd < 0 || fds[i].revents) continue;
        struct rs_socket_slot *slot = rs_socket_slot(fds[i].fd);
        if (!slot) { fds[i].revents = 0x20; cnt++; continue; }
        if ((fds[i].events & 0x1) && FD_ISSET(slot->raw, RS_SET(r))) fds[i].revents |= 0x1;
        if ((fds[i].events & 0x4) && FD_ISSET(slot->raw, RS_SET(w))) {
            fds[i].revents |= 0x4;
            if (rs_connect_failed(slot)) fds[i].revents |= 0x8 | 0x10; /* POLLERR, POLLHUP */
        }
        if (fds[i].revents) cnt++;
    }
    return cnt;
}

/* positional and vectored I/O over plain calls */
#ifndef RS_AROS_ABIV1
long pread(int fd, void *b, size_t n, off_t off) {
    off_t cur = lseek(fd, 0, SEEK_CUR); if (cur < 0) return -1;
    if (lseek(fd, off, SEEK_SET) < 0) return -1;
    long r = read(fd, b, n); lseek(fd, cur, SEEK_SET); return r;
}
#endif
long pwrite(int fd, const void *b, size_t n, off_t off) {
    off_t cur = lseek(fd, 0, SEEK_CUR); if (cur < 0) return -1;
    if (lseek(fd, off, SEEK_SET) < 0) return -1;
    struct rs_kept_date *k = rs_kept_take(fd);
    long r = write(fd, b, n);
    rs_kept_changed(k, r > 0);
    lseek(fd, cur, SEEK_SET); return r;
}
long readv(int fd, const struct iovec *v, int n) {
    long total = 0;
    for (int i = 0; i < n; i++) { long r = read(fd, v[i].iov_base, v[i].iov_len); if (r < 0) return total ? total : r; total += r; if ((size_t)r < v[i].iov_len) break; }
    return total;
}

long rs_fd_readv(int fd, const struct iovec *v, int n) {
#ifdef RS_AROS_ABIV1
    if (rs_stream_tagged(fd)) {
        for (int i = 0; i < n; i++) if (v[i].iov_len) return rs_stream_read(fd, v[i].iov_base, v[i].iov_len);
        return 0;
    }
#endif
    if (!rs_socket_tagged(fd)) return readv(fd, v, n);
    if (n < 0) { errno = EINVAL; return -1; }
    for (int i = 0; i < n; i++) if (v[i].iov_len) return rs_recv(fd, v[i].iov_base, v[i].iov_len, 0);
    return 0;
}
#ifdef RS_AROS_ABIV1
/* Mainline's only writev is net.lib's, for sockets. Files get the same
 * short-write semantics as readv above. */
static long rs_file_writev(int fd, const struct iovec *v, int n) {
    long total = 0;
    for (int i = 0; i < n; i++) { long r = write(fd, v[i].iov_base, v[i].iov_len); if (r < 0) return total ? total : r; total += r; if ((size_t)r < v[i].iov_len) break; }
    return total;
}
#define writev rs_file_writev
#endif
long rs_fd_writev(int fd, const struct iovec *v, int n) {
#ifdef RS_AROS_ABIV1
    if (rs_stream_tagged(fd)) {
        for (int i = 0; i < n; i++) if (v[i].iov_len) return rs_stream_write(fd, v[i].iov_base, v[i].iov_len);
        return 0;
    }
#endif
    if (!rs_socket_tagged(fd)) {
        struct rs_kept_date *k = rs_kept_take(fd);
        long rc = writev(fd, (const struct iovec *)v, n);
        rs_kept_changed(k, rc > 0);
        return rc;
    }
    if (n < 0) { errno = EINVAL; return -1; }
    for (int i = 0; i < n; i++) if (v[i].iov_len) return rs_send(fd, v[i].iov_base, v[i].iov_len, 0);
    return 0;
}

#include "selector_aros.inc"

#ifdef RS_AROS_ABIV1
/* Mainline posixc writes the errno of a failed open() to its own stdc base instead of the
 * calling thread's errno (since "stdc: make errno per thread", 956444232f, 2026-11-06; seen on
 * the nightly 20261110): errno keeps whatever an earlier call left, so a missing file read as
 * "File exists" or "No error". errno is cleared before the call; when the call fails and
 * leaves it clear, the reason is taken from the path. With a fixed posixc errno is set and
 * nothing here applies. */
static int rs_open_errno(const char *p, int flags, mode_t mode) {
    struct stat st;
    int fd;
    errno = 0;
    fd = open(p, flags, mode);
    if (fd < 0 && errno == 0) {
        if (stat(p, &st) == 0)
            errno = ((flags & O_CREAT) && (flags & O_EXCL)) ? EEXIST : S_ISDIR(st.st_mode) ? EISDIR : EACCES;
        else if (errno == 0)
            errno = ENOENT;
    }
    return fd;
}
#else
#define rs_open_errno open
#endif

/* Names are distinct from CRT symbols: internal CRT calls cannot re-enter this gate. */
int rs_fs_open(const char *p, int flags, ...) {
    mode_t mode = 0;
    if (flags & O_CREAT) { va_list ap; va_start(ap, flags); mode = (mode_t)va_arg(ap, int); va_end(ap); }
    RS_FS(int, -1, rs_kept_opened(rs_open_errno(p, flags, mode)));
}
int rs_fs_stat(const char *p, struct stat *s) { RS_FS(int, -1, stat(p,s)); }

/* Names in the program's own form and dos.library. A program linked with
 * -nix gives posixc Unix-form names, which posixc converts before calling
 * DOS; code of ours that calls DOS itself converts them the same way
 * (upath_aros.c). Whether the program uses them is posixc's state, set by
 * -nix's startup code and not readable from outside; getcwd shows it: it
 * answers "/RAM/x" with it and "RAM:x" without, and an AmigaDOS name of a
 * directory never begins with '/'. Called with rs_fs_mutex held, since
 * getcwd uses posixc's shared conversion buffer. */
static int rs_unix_names_locked(void) {
    static int known = -1;
    if (known >= 0) return known;
    for (size_t size = 256; size <= 65536; size *= 2) {
        char *buf = malloc(size);
        if (!buf) { errno = ENOMEM; return -1; }
        if (getcwd(buf, size)) {
            known = buf[0] == '/';
            free(buf);
            return known;
        }
        int err = errno;
        free(buf);
        if (err != ERANGE) { errno = err; return -1; }
    }
    errno = ENAMETOOLONG;
    return -1;
}

/* The AmigaDOS name for p, in memory from malloc; NULL with errno. */
static char *rs_dos_name_locked(const char *p) {
    int unix_names = rs_unix_names_locked();
    if (unix_names < 0) return NULL;
    size_t size = strlen(p) + 2;
    char *dos = malloc(size);
    if (!dos) { errno = ENOMEM; return NULL; }
    if (!unix_names) { memcpy(dos, p, size - 1); return dos; }
    if (rs_upath_to_dos(p, dos, size) < 0) { int err = errno; free(dos); errno = err; return NULL; }
    return dos;
}

/* For Rust code that hands names to DOS or the shell (std::process on
 * ABIv1). Returns 0, or -1 with errno (ERANGE when buf is too small). */
int rs_path_dos(const char *p, char *buf, size_t size) {
    int lock_error = pthread_mutex_lock(&rs_fs_mutex);
    if (lock_error) { errno = lock_error; return -1; }
    char *dos = rs_dos_name_locked(p);
    int err = errno, rc = -1;
    if (dos) {
        size_t len = strlen(dos);
        if (len < size) { memcpy(buf, dos, len + 1); rc = 0; } else err = ERANGE;
        free(dos);
    }
    pthread_mutex_unlock(&rs_fs_mutex);
    errno = err;
    return rc;
}

/* File times. A file has one, of its last change, in fiftieths of a second of
 * local time since 1978. An access time cannot be stored: given along with a
 * modification time it is passed over, as the C library's utimes does; asked
 * for alone it is ENOTSUP. utimes itself is not used, because it leaves out
 * the time zone that stat adds. */
#define RS_UTIME_NOW  (-1L)
#define RS_UTIME_OMIT (-2L)
#define RS_1978 (2922LL * 24 * 60 * 60)

/* 1: *ds is the time to set, 0: nothing to set, -1: errno. */
static int rs_file_date(const struct timespec *ts, struct DateStamp *ds) {
    DateStamp(ds);
    if (!ts) return 1;
    for (int i = 0; i < 2; i++)
        if (ts[i].tv_nsec != RS_UTIME_NOW && ts[i].tv_nsec != RS_UTIME_OMIT &&
            (ts[i].tv_nsec < 0 || ts[i].tv_nsec > 999999999)) { errno = EINVAL; return -1; }
    if (ts[1].tv_nsec == RS_UTIME_OMIT) {
        if (ts[0].tv_nsec == RS_UTIME_OMIT) return 0;
        errno = ENOTSUP;
        return -1;
    }
    if (ts[1].tv_nsec == RS_UTIME_NOW) return 1;
    /* The C library's time zone in minutes, seen in its clock. */
    struct timespec now;
    if (clock_gettime(CLOCK_REALTIME, &now) < 0) return -1;
    long long local = ds->ds_Days * 86400LL + ds->ds_Minute * 60LL + ds->ds_Tick / TICKS_PER_SECOND;
    long long difference = (long long)now.tv_sec - RS_1978 - local;
    long long zone = (difference + (difference < 0 ? -30 : 30)) / 60 * 60;
    long long t = (long long)ts[1].tv_sec - RS_1978 - zone;
    if (t < 0) { errno = EINVAL; return -1; } /* before 1978 */
    ds->ds_Days = t / 86400;
    ds->ds_Minute = t % 86400 / 60;
    ds->ds_Tick = t % 60 * TICKS_PER_SECOND + ts[1].tv_nsec / (1000000000 / TICKS_PER_SECOND);
    return 1;
}
#ifndef RS_AROS_ABIV1
/* The FAT handler of ABIv11 changes a date or a protection and answers FALSE
 * with error 0. That is taken for done only from a FAT volume, and for a date
 * only if the file has it now (the handler rounds up by two seconds). The
 * caller puts an error in IoErr first, so that a zero is the handler's own. */
static int rs_fat_done(const char *dos, const struct DateStamp *ds) {
    int fat = 0, found = 1;
    char volume[1024];
    const char *colon = strchr(dos, ':');
    BPTR lock = Lock((CONST_STRPTR)dos, SHARED_LOCK);
    if (!lock) { /* open for writing: ask its volume */
        size_t n = colon ? (size_t)(colon - dos) + 1 : 0;
        if (n >= sizeof volume) return 0;
        memcpy(volume, dos, n);
        volume[n] = 0;
        found = 0;
        lock = Lock((CONST_STRPTR)volume, SHARED_LOCK);
        if (!lock) return 0;
    }
    struct InfoData *info = AllocVec(sizeof *info, MEMF_PUBLIC | MEMF_CLEAR);
    if (info && Info(lock, info) && info->id_VolumeNode) {
        struct DosList *node = BADDR(info->id_VolumeNode);
        fat = (node->dol_misc.dol_volume.dol_DiskType & ~0xffUL) == ID_FAT_DISK;
    }
    FreeVec(info);
    if (fat && ds && found) {
        struct FileInfoBlock *fib = AllocDosObject(DOS_FIB, NULL);
        fat = 0;
        if (fib && Examine(lock, fib)) {
            long long late = (fib->fib_Date.ds_Days - (long long)ds->ds_Days) * 86400
                + (fib->fib_Date.ds_Minute - (long long)ds->ds_Minute) * 60
                + (fib->fib_Date.ds_Tick - (long long)ds->ds_Tick) / TICKS_PER_SECOND;
            fat = late >= -2 && late <= 2;
        }
        if (fib) FreeDosObject(DOS_FIB, fib);
    }
    UnLock(lock);
    return fat;
}
#endif
static int rs_set_file_date(const char *dos, const struct DateStamp *ds) {
    SetIoErr(ERROR_OBJECT_NOT_FOUND);
    if (SetFileDate((CONST_STRPTR)dos, ds)) return 0;
    LONG error = IoErr();
#ifndef RS_AROS_ABIV1
    if (error == 0 && rs_fat_done(dos, ds)) return 0;
#endif
    switch (error) {
    case ERROR_OBJECT_NOT_FOUND: case ERROR_DIR_NOT_FOUND: case ERROR_DEVICE_NOT_MOUNTED: errno = ENOENT; break;
    case ERROR_OBJECT_IN_USE: errno = EBUSY; break;
    case ERROR_WRITE_PROTECTED: case ERROR_DISK_WRITE_PROTECTED: errno = EACCES; break;
    case ERROR_ACTION_NOT_KNOWN: case ERROR_NOT_IMPLEMENTED: errno = ENOTSUP; break;
    default: errno = EIO;
    }
    return -1;
}
int rs_utimensat(int fd, const char *p, const struct timespec ts[2], int flags) {
    ATCHECK(fd);
    struct DateStamp ds;
    int set = rs_file_date(ts, &ds);
    if (set < 0) return -1;
    struct stat s;
    int rc = flags & RS_AT_SYMLINK_NOFOLLOW ? rs_fs_lstat(p, &s) : stat(p, &s);
    if (rc < 0) return -1;
    if (S_ISLNK(s.st_mode)) { errno = ENOTSUP; return -1; } /* no time of its own */
    if (!set) return 0;
    int lock_error = pthread_mutex_lock(&rs_fs_mutex);
    if (lock_error) { errno = lock_error; return -1; }
    char *dos = rs_dos_name_locked(p);
    int err = errno;
    pthread_mutex_unlock(&rs_fs_mutex);
    if (!dos) { errno = err; return -1; }
    /* The handler is asked about the object, not about a link to it. A file
     * open for writing cannot be locked; its name is used as given. */
    char target[1024];
    const char *name = dos;
    BPTR lock = Lock((CONST_STRPTR)dos, SHARED_LOCK);
    if (lock) {
        if (NameFromLock(lock, (STRPTR)target, sizeof target)) name = target;
        UnLock(lock);
    }
    rc = rs_set_file_date(name, &ds);
    err = errno;
    free(dos);
    errno = err;
    return rc;
}
static int rs_futimens_locked(int fd, const struct DateStamp *ds, int set) {
    char name[1024];
    long handle = rs_file_handle(fd);
    if (!handle) { errno = EBADF; return -1; }
    if (!NameFromFH((BPTR)handle, (STRPTR)name, sizeof name)) { errno = ENOTSUP; return -1; }
    if (!set) return 0;
    int flags = fcntl(fd, F_GETFL);
    struct rs_kept_date *k = NULL;
    if (flags < 0 || (flags & O_ACCMODE) != O_RDONLY) {
        k = malloc(sizeof *k);
        if (!k) { errno = ENOMEM; return -1; }
        k->handle = handle;
        k->date = *ds;
    }
    if (rs_set_file_date(name, ds) < 0) { int err = errno; free(k); errno = err; return -1; }
    free(rs_kept_take(fd)); /* an earlier time */
    rs_kept_put(k);
    return 0;
}
int rs_futimens(int fd, const struct timespec ts[2]) {
    struct DateStamp ds;
    int set = rs_file_date(ts, &ds);
    if (set < 0) return -1;
    RS_FS(int, -1, rs_futimens_locked(fd, &ds, set));
}

/* The full name of the program file, for std::env::current_exe, in the
 * program's own form of names. From a Shell file is the last part of argv[0],
 * the word typed there, and the directory the one the program was loaded from
 * (PROGDIR:). Without argv[0] file is NULL: Workbench started the program and
 * names it in the first argument of its message. 0, or -1 with errno. */
int rs_program_path(const char *file, char *buf, size_t size) {
    BPTR directory = GetProgramDir();
    if (!file) {
        if (!WBenchMsg || WBenchMsg->sm_NumArgs < 1 || !WBenchMsg->sm_ArgList[0].wa_Name) { errno = ENOENT; return -1; }
        directory = WBenchMsg->sm_ArgList[0].wa_Lock;
        file = (const char *)WBenchMsg->sm_ArgList[0].wa_Name;
    }
    if (!directory) { errno = ENOENT; return -1; } /* a resident program */
    int lock_error = pthread_mutex_lock(&rs_fs_mutex);
    if (lock_error) { errno = lock_error; return -1; }
    int unix_names = rs_unix_names_locked(), err = errno;
    pthread_mutex_unlock(&rs_fs_mutex);
    if (unix_names < 0) { errno = err; return -1; }
    /* One byte in front for the slash of a Unix name. */
    if (size < 2 || !NameFromLock(directory, (STRPTR)buf + 1, size - 1)
        || !AddPart((STRPTR)buf + 1, (CONST_STRPTR)file, size - 1)) {
        errno = ERANGE;
        return -1;
    }
    char *volume = strchr(buf + 1, ':');
    if (unix_names && volume) {
        buf[0] = '/';
        /* "Volume:file" is "/Volume/file". */
        *volume = '/';
    } else {
        memmove(buf, buf + 1, strlen(buf + 1) + 1);
    }
    return 0;
}

#ifdef RS_AROS_ABIV1
int rs_fs_lstat(const char *p, struct stat *s) { RS_FS(int, -1, lstat(p,s)); }
#else
/* The ABIv11 C library's lstat follows a soft link in the last component, so
 * symlink_metadata never reported a link and std's remove_dir_all treated a
 * link given as its path as the directory it points to. Ask the handler
 * about the last component alone: lock the parent (DOS resolves links on the
 * way there) and read the name as a link. A file reached through a linked
 * directory is not itself a link. A dangling link is reported too.
 *
 * The answer is yes, no or unknown, and unknown is never taken for no:
 * rs_lstat then fails rather than report what lstat found behind a possible
 * link, which remove_dir_all would enter. No is:
 *   - a last component that cannot name a link: none (a volume, a trailing
 *     slash, "..", which POSIX resolves as well);
 *   - ReadLink answering 0: a handler without links (FAT, as posixc's
 *     readlink notes);
 *   - ReadLink failing with ERROR_OBJECT_WRONG_TYPE (ram-handler on an
 *     object that is not a link), ERROR_OBJECT_NOT_FOUND (SFS answers that
 *     for any object that is not a link, filesystemmain.c ACTION_READ_LINK;
 *     for a name that does not exist it is right as well) or
 *     ERROR_ACTION_NOT_KNOWN / ERROR_NOT_IMPLEMENTED (no links).
 * Anything else, including a name that does not convert and a parent that
 * does not lock, is unknown, with errno set. */
enum { RS_LINK_UNKNOWN = -1, RS_LINK_NO = 0, RS_LINK_YES = 1 };
static int rs_soft_link_probe(const char *p, ssize_t *length) {
    char *dos = rs_dos_name_locked(p);
    if (!dos) return RS_LINK_UNKNOWN;
    const char *name = (const char *)FilePart((STRPTR)dos);
    if (!*name) { free(dos); return RS_LINK_NO; }
    /* The parent is the name up to the last component, with one separating
     * '/' dropped ("a/x" -> "a"), except where that '/' is itself a step to
     * a parent: "/x", "a//x" (from "a/../x"), "RAM:/x" keep it. */
    size_t plen = (size_t)(name - dos);
    if (plen >= 2 && dos[plen - 1] == '/' && dos[plen - 2] != '/' && dos[plen - 2] != ':') plen--;
    char *parent = malloc(plen + 1);
    if (!parent) { free(dos); errno = ENOMEM; return RS_LINK_UNKNOWN; }
    memcpy(parent, dos, plen);
    parent[plen] = 0;
    BPTR dir = Lock((STRPTR)parent, SHARED_LOCK);
    LONG ioerr = dir ? 0 : IoErr();
    free(parent);
    if (!dir) {
        free(dos);
        errno = ioerr == ERROR_OBJECT_NOT_FOUND || ioerr == ERROR_DIR_NOT_FOUND ? ENOENT : EIO;
        return RS_LINK_UNKNOWN;
    }
    char target[1024];
    struct FileLock *fl = BADDR(dir);
    LONG n = ReadLink(fl->fl_Task, dir, (STRPTR)name, (STRPTR)target, sizeof target);
    ioerr = IoErr();
    UnLock(dir);
    free(dos);
    if (n > 0) { *length = (ssize_t)strnlen(target, sizeof target); return RS_LINK_YES; }
    if (n == -2) { *length = (ssize_t)sizeof target; return RS_LINK_YES; }
    if (n == 0) return RS_LINK_NO;
    if (ioerr == ERROR_OBJECT_WRONG_TYPE || ioerr == ERROR_OBJECT_NOT_FOUND ||
        ioerr == ERROR_ACTION_NOT_KNOWN || ioerr == ERROR_NOT_IMPLEMENTED)
        return RS_LINK_NO;
    errno = EIO;
    return RS_LINK_UNKNOWN;
}
static int rs_lstat(const char *p, struct stat *s) {
    int saved = errno;
    int rc = lstat(p, s);
    int err = errno;
    if (rc < 0 && err != ENOENT) return rc;
    ssize_t len = 0;
    switch (rs_soft_link_probe(p, &len)) {
    case RS_LINK_NO:
        errno = rc < 0 ? err : saved;
        return rc;
    case RS_LINK_UNKNOWN:
        /* With lstat's ENOENT nothing is reported either way; else fail. */
        if (rc < 0) errno = err;
        return -1;
    }
    if (rc < 0) memset(s, 0, sizeof *s);
    s->st_mode = S_IFLNK | S_IRWXU | S_IRWXG | S_IRWXO;
    s->st_size = len;
    s->st_nlink = 1;
    errno = saved;
    return 0;
}
int rs_fs_lstat(const char *p, struct stat *s) { RS_FS(int, -1, rs_lstat(p,s)); }
#endif
int rs_fs_mkdir(const char *p, mode_t m) { RS_FS(int, -1, mkdir(p,m)); }
int rs_fs_rmdir(const char *p) { RS_FS(int, -1, rmdir(p)); }
int rs_fs_unlink(const char *p) { RS_FS(int, -1, unlink(p)); }
int rs_fs_rename(const char *a, const char *b) { RS_FS(int, -1, rename(a,b)); }
int rs_fs_link(const char *a, const char *b) { RS_FS(int, -1, link(a,b)); }
int rs_fs_symlink(const char *a, const char *b) { RS_FS(int, -1, symlink(a,b)); }
ssize_t rs_fs_readlink(const char *p, char *b, size_t n) { RS_FS(ssize_t, -1, readlink(p,b,n)); }
char *rs_fs_realpath(const char *p, char *b) { RS_FS(char *, NULL, realpath(p,b)); }
int rs_fs_chdir(const char *p) { RS_FS(int, -1, chdir(p)); }
char *rs_fs_getcwd(char *b, size_t n) { RS_FS(char *, NULL, getcwd(b,n)); }
#ifdef RS_AROS_ABIV1
int rs_fs_access(const char *path, int mode) { RS_FS(int, -1, access(path, mode)); }
#endif
DIR *rs_fs_opendir(const char *p) { RS_FS(DIR *, NULL, opendir(p)); }
int rs_fs_closedir(DIR *d) { RS_FS(int, -1, closedir(d)); }
#ifdef RS_AROS_ABIV1
/* Mainline: pipes of our own, which answer a read with what is there. */
int rs_fs_pipe(int p[2]) { return rs_stream_pipe(p); }
#else
int rs_fs_pipe(int p[2]) { RS_FS(int, -1, pipe(p)); }
#endif
#ifdef RS_AROS_ABIV1
/* The DOS handle of a descriptor, for process_aros.c. */
int rs_fs_handle(int fd, long *handle) { RS_FS(int, -1, __get_default_file(fd, handle)); }
#endif
int rs_fs_chown(const char *p, uid_t u, gid_t g) { RS_FS(int, -1, chown(p,u,g)); }
int rs_fs_lchown(const char *p, uid_t u, gid_t g) { RS_FS(int, -1, lchown(p,u,g)); }
#ifdef RS_AROS_ABIV1
int rs_fs_chmod(const char *p, mode_t m) { RS_FS(int, -1, chmod(p,m)); }
int rs_fd_fchmod(int fd, mode_t m) { RS_FS(int, -1, fchmod(fd,m)); }
#else
/* See rs_fat_done. A refusal without a reason from elsewhere is EIO. */
static int rs_chmod_answer(int rc, int saved, const char *dos) {
    if (rc < 0 && errno == 0) {
        if (dos && rs_fat_done(dos, NULL)) { errno = saved; return 0; }
        errno = EIO;
    }
    return rc;
}
static int rs_chmod_name(const char *p, mode_t m) {
    int saved = errno;
    SetIoErr(ERROR_OBJECT_NOT_FOUND);
    int rc = chmod(p, m);
    if (rc == 0 || errno != 0) return rc;
    char *dos = rs_dos_name_locked(p);
    errno = 0;
    rc = rs_chmod_answer(rc, saved, dos);
    int err = errno;
    free(dos);
    errno = err;
    return rc;
}
static int rs_chmod_file(int fd, mode_t m) {
    int saved = errno;
    char name[1024];
    SetIoErr(ERROR_OBJECT_NOT_FOUND);
    int rc = fchmod(fd, m);
    if (rc == 0 || errno != 0) return rc;
    long handle = rs_file_handle(fd);
    int named = handle && NameFromFH((BPTR)handle, (STRPTR)name, sizeof name);
    errno = 0;
    return rs_chmod_answer(rc, saved, named ? name : NULL);
}
int rs_fs_chmod(const char *p, mode_t m) { RS_FS(int, -1, rs_chmod_name(p,m)); }
int rs_fd_fchmod(int fd, mode_t m) { RS_FS(int, -1, rs_chmod_file(fd,m)); }
#endif
int rs_fs_openat(int fd, const char *p, int flags, ...) {
    mode_t mode = 0;
    if (flags & O_CREAT) { va_list ap; va_start(ap, flags); mode = (mode_t)va_arg(ap, int); va_end(ap); }
    RS_FS(int, -1, rs_kept_opened(openat(fd,p,flags,mode)));
}
int rs_fs_mkdirat(int fd, const char *p, mode_t m) { RS_FS(int, -1, mkdirat(fd,p,m)); }
int rs_fs_unlinkat(int fd, const char *p, int f) { RS_FS(int, -1, unlinkat(fd,p,f)); }
int rs_fs_linkat(int a, const char *p, int b, const char *q, int f) { RS_FS(int, -1, linkat(a,p,b,q,f)); }
int rs_fs_renameat(int a, const char *p, int b, const char *q) { RS_FS(int, -1, renameat(a,p,b,q)); }
int rs_fs_fstatat(int fd, const char *p, struct stat *s, int f) { RS_FS(int, -1, fstatat(fd,p,s,f)); }
