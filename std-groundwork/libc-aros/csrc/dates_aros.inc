/* The time and the name of an open file. Included by compat.c; compiled for
 * the host against a stand-in for DOS by tests/test_file_dates.py.
 *
 * DOS changes a time by name. A full name is a poor way to say which file:
 * handlers cut one off after 255 bytes or so and then find nothing. So a file
 * is named by the lock of its directory and its own name, whatever the depth.
 * An empty name with the lock of the file itself would be shorter still, but
 * the FAT handler of ABIv11 takes the file's data for a directory then. */
struct rs_place {
    BPTR dir;       /* 0 for a volume, whose name ends in a colon */
    int cut;        /* the name may be longer than DOS can tell */
    char name[MAXFILENAMELENGTH + 1];
};
/* These answer 0 or a DOS error, never 0 for a failure. */
static LONG rs_dos_error(void) {
    LONG error = IoErr();
    return error ? error : ERROR_SEEK_ERROR;
}
static LONG rs_place_name(struct rs_place *p, struct FileInfoBlock *fib) {
    size_t n = strnlen((const char *)fib->fib_FileName, MAXFILENAMELENGTH - 1);
    memcpy(p->name, fib->fib_FileName, n);
    p->cut = n >= MAXFILENAMELENGTH - 2; /* FAT leaves one byte more */
    if (!p->dir) p->name[n++] = ':';
    p->name[n] = 0;
    return 0;
}
static LONG rs_place_of_lock(BPTR lock, struct rs_place *p) {
    struct FileInfoBlock *fib = AllocDosObject(DOS_FIB, NULL);
    LONG error = 0;
    if (!fib) return ERROR_NO_FREE_STORE;
    SetIoErr(0);
    p->dir = ParentDir(lock);
    if (!p->dir) error = IoErr(); /* none for a volume */
    if (!error) error = Examine(lock, fib) ? rs_place_name(p, fib) : rs_dos_error();
    FreeDosObject(DOS_FIB, fib);
    return error;
}
static LONG rs_place_of_handle(BPTR file, struct rs_place *p) {
    struct FileInfoBlock *fib = AllocDosObject(DOS_FIB, NULL);
    LONG error;
    if (!fib) return ERROR_NO_FREE_STORE;
    SetIoErr(0);
    p->dir = ParentOfFH(file);
    if (!p->dir) error = rs_dos_error();
    else error = ExamineFH(file, fib) ? rs_place_name(p, fib) : rs_dos_error();
    FreeDosObject(DOS_FIB, fib);
    return error;
}
static void rs_place_done(struct rs_place *p) {
    if (p->dir) UnLock(p->dir);
    p->dir = BNULL;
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
static LONG rs_name_date(const char *dos, const struct DateStamp *ds) {
    SetIoErr(ERROR_OBJECT_NOT_FOUND);
    if (SetFileDate((CONST_STRPTR)dos, ds)) return 0;
    LONG error = IoErr();
#ifndef RS_AROS_ABIV1
    if (error == 0 && rs_fat_done(dos, ds)) return 0;
#endif
    return error ? error : ERROR_SEEK_ERROR;
}
static LONG rs_place_date(const struct rs_place *p, const struct DateStamp *ds) {
    if (!p->dir) return rs_name_date(p->name, ds);
    BPTR old = CurrentDir(p->dir);
    LONG error = rs_name_date(p->name, ds);
    CurrentDir(old);
    return error == ERROR_OBJECT_NOT_FOUND && p->cut ? ERROR_LINE_TOO_LONG : error;
}
static int rs_dos_errno(LONG error) {
    switch (error) {
    case ERROR_OBJECT_NOT_FOUND: case ERROR_DIR_NOT_FOUND: case ERROR_DEVICE_NOT_MOUNTED: return ENOENT;
    case ERROR_OBJECT_IN_USE: return EBUSY;
    case ERROR_WRITE_PROTECTED: case ERROR_DISK_WRITE_PROTECTED: return EACCES;
    case ERROR_ACTION_NOT_KNOWN: case ERROR_NOT_IMPLEMENTED: return ENOTSUP;
    case ERROR_NO_FREE_STORE: return ENOMEM;
    case ERROR_LINE_TOO_LONG: return ENAMETOOLONG;
    default: return EIO;
    }
}

/* Keeping a time over the close. Handlers date a file when a handle that wrote
 * to it is closed, so a time set with futimens before would be lost. It is kept
 * here with the DOS handle and set again after the last descriptor of that
 * handle is closed: by close, by dup2 onto it, or at the end of the program. A
 * later write or truncation that changed something makes it void.
 *
 * Looking a time up, closing and setting it again is one step under
 * rs_fs_mutex, as every descriptor is made and closed under it; otherwise two
 * descriptors closed at once could each take the other for the last. The list
 * has its own mutex, taken inside, because writes do not hold rs_fs_mutex. */
struct rs_kept_date { struct rs_kept_date *next; long handle; struct DateStamp date; };
static struct rs_kept_date *rs_kept_dates;
static pthread_mutex_t rs_kept_mutex = PTHREAD_MUTEX_INITIALIZER;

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
struct rs_closing { struct rs_kept_date *kept; BPTR lock; struct rs_place place; LONG error; };
static void rs_closing_done(struct rs_closing *c) {
    rs_place_done(&c->place);
    if (c->lock) UnLock(c->lock);
    free(c->kept);
}
/* Before the descriptor goes; 0 when there is nothing to do afterwards. The
 * lock keeps hold of the file itself, which may have another name by the time
 * it is closed. A handle opened exclusively gives none, only its name. */
static int rs_kept_closing(int fd, struct rs_closing *c) {
    *c = (struct rs_closing){.kept = rs_kept_take(fd)};
    if (!c->kept) return 0;
    for (int other = 0, n = rs_descriptors(); other < n; other++)
        if (other != fd && rs_file_handle(other) == c->kept->handle) {
            rs_kept_put(c->kept);
            return 0;
        }
    c->lock = DupLockFromFH((BPTR)c->kept->handle);
    if (!c->lock) c->error = rs_place_of_handle((BPTR)c->kept->handle, &c->place);
    return 1;
}
/* After it: 0, or -1 with errno when the file did not get its time. That a
 * file is gone is no error, but only its own name can tell: not finding out
 * the name is an error like any other. */
static int rs_kept_closed(struct rs_closing *c) {
    LONG error = c->error;
    /* Twice, as another program may rename the file between the two steps. */
    for (int i = 0; c->lock && i < 2; i++) {
        rs_place_done(&c->place);
        error = rs_place_of_lock(c->lock, &c->place);
        if (error) break;
        error = rs_place_date(&c->place, &c->kept->date);
        if (error != ERROR_OBJECT_NOT_FOUND) break;
    }
    int named = c->place.name[0] != 0;
    if (!c->lock && !error) error = rs_place_date(&c->place, &c->kept->date);
    rs_closing_done(c);
    if (!error || (named && error == ERROR_OBJECT_NOT_FOUND)) return 0;
    errno = rs_dos_errno(error);
    return -1;
}
