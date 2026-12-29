/* Sockets over bsdsocket.library, from any task of the program. Included by
 * compat.c.
 *
 * A bsdsocket library base normally belongs to the task that opened it, and
 * so do the descriptors made through it. Two arrangements follow from what
 * the stack offers, chosen when a base is opened:
 *
 *  - Shared base. AROSTCP on mainline since 2026-11-06 lets every task of a
 *    program call through one base (SBTC_CAN_SHARE_LIBRARY_BASES, as
 *    Roadshow). A socket then works from any thread and may move between
 *    them, which is what Rust's Send and Sync network types promise.
 *  - One base per task. Older stacks, ABIv11 included, refuse the request.
 *    Every thread opens its own base on first use and closes it when it
 *    ends. A socket stays with the thread that made it; using it elsewhere
 *    fails with ENOTSUP. Dropping it elsewhere is allowed: the owner closes
 *    it at its next socket call or when it ends.
 *
 * SocketBase is defined here, not taken from the SDK's net.lib: referencing
 * it there pulls in net.lib's autoinit, which puts up "Unable to open
 * bsdsocket.library" and exits when no TCP/IP stack is running. The library
 * is optional here: without it socket calls fail with ENETDOWN, and a stack
 * started later is found by the next call. */
#include <utility/hooks.h>

#ifndef SBTC_CAN_SHARE_LIBRARY_BASES
#define SBTC_CAN_SHARE_LIBRARY_BASES 51
#endif
#ifndef SBTC_ERROR_HOOK
#define SBTC_ERROR_HOOK 68
#endif
/* struct ErrorHookMsg of <libraries/bsdsocket.h>, which older SDKs lack. */
struct rs_error_message { ULONG size, action; LONG code; };
#define RS_ERROR_SET_ERRNO 1

struct Library *SocketBase = NULL;
extern STRPTR _ProgramName;

/* One opened base. rs_net_main serves the startup task, or every task once
 * its base is shared; other tasks have one of their own only without that. */
struct rs_net {
    struct Library *base;
    struct Task *owner;
    int shared;
    volatile int pending;   /* foreign drops waiting for the owner */
    LONG error;             /* the stack's errno for an unshared base */
};
static struct rs_net rs_net_main;
static pthread_mutex_t rs_net_mutex = PTHREAD_MUTEX_INITIALIZER;
static pthread_key_t rs_net_key;
static int rs_net_key_made;

/* Descriptors are numbers of our own: BSD and DOS descriptors are separate
 * namespaces, and two bases can both have a socket 3. */
#define RS_SOCKET_TAG 0x40000000
#define RS_SOCKET_SLOTS 1024
/* Sockets one base may have, as the program sees it. The stack's own numbers
 * say nothing about that: with fd.library (mainline since November 2026) they
 * are given out for the whole system, files included, and pass 63 once other
 * programs hold enough. The sets for WaitSelect therefore have room for more
 * than an fd_set; the stack takes as many bits as it is told. */
#ifdef RS_AROS_ABIV1
#define RS_SOCKETS 64
#else
/* The 64-bit stack of ABIv11 looks for a free number in 32-bit words with
 * 64-bit arithmetic: with 0 to 31 taken it gives out 0 again, over the socket
 * that has it. */
#define RS_SOCKETS 32
#endif
#define RS_SOCKET_NUMBERS 4096
struct rs_socket_set { unsigned long bits[RS_SOCKET_NUMBERS / (8 * sizeof(unsigned long))]; };
#define RS_SET(s) ((fd_set *)(void *)(s).bits)
/* live: taken. pending: no descriptor for the program, because the socket is
 * still being made (RS_MAKING) or already being closed (RS_CLOSING). */
#define RS_CLOSING 1
#define RS_MAKING 2
struct rs_socket_slot { struct rs_net *net; int raw; unsigned char live, pending, connecting; int fdflags, status, error; };
static struct rs_socket_slot rs_socket_slots[RS_SOCKET_SLOTS];
/* Guards the slots. Forbid() would not: on an SMP kernel it holds only the
 * caller's own processor. Held for a few instructions, never across a call to
 * the stack. Made ready before the program starts. */
static struct SignalSemaphore rs_socket_lock;
#define RS_SLOTS_LOCK() ObtainSemaphore(&rs_socket_lock)
#define RS_SLOTS_UNLOCK() ReleaseSemaphore(&rs_socket_lock)
static void rs_socket_drop(struct rs_socket_slot *slot)
{
    RS_SLOTS_LOCK();
    *slot = (struct rs_socket_slot){0};
    RS_SLOTS_UNLOCK();
}
static int rs_socket_tagged(int fd) { return fd >= RS_SOCKET_TAG; }

/* The stack reports errors of a shared base through this hook, on the task
 * that made the call; the base's own errno would be everybody's. */
AROS_UFH3(static IPTR, rs_net_error,
    AROS_UFHA(struct Hook *, hook, A0),
    AROS_UFHA(APTR, object, A2),
    AROS_UFHA(struct rs_error_message *, message, A1))
{
    AROS_USERFUNC_INIT
    (void)hook; (void)object;
    if (message->action == RS_ERROR_SET_ERRNO) errno = message->code;
    return 0;
    AROS_USERFUNC_EXIT
}
static struct Hook rs_net_hook;

/* Open a base for the calling task and share it if the stack can. */
static struct Library *rs_net_open(LONG *error, int *shared)
{
    struct Library *SocketBase = OpenLibrary("bsdsocket.library", 4);
    if (shared) *shared = 0;
    if (!SocketBase) return NULL;
    SocketBaseTags(SBTM_SETVAL(SBTC_ERRNOPTR(sizeof(*error))), (IPTR)error,
                   SBTM_SETVAL(SBTC_LOGTAGPTR), (IPTR)_ProgramName, TAG_END);
    if (shared) {
        rs_net_hook.h_Entry = (HOOKFUNC)rs_net_error;
        /* The hook first: a base must not be shared without one. A stack
           that does not know a tag answers with the tag's position. */
        if (SocketBaseTags(SBTM_SETVAL(SBTC_ERROR_HOOK), (IPTR)&rs_net_hook, TAG_END) == 0 &&
            SocketBaseTags(SBTM_SETVAL(SBTC_CAN_SHARE_LIBRARY_BASES), 1, TAG_END) == 0)
            *shared = 1;
    }
    return SocketBase;
}

static void rs_socket_forget(struct rs_net *net)
{
    RS_SLOTS_LOCK();
    for (int i = 0; i < RS_SOCKET_SLOTS; i++)
        if (rs_socket_slots[i].net == net) rs_socket_slots[i] = (struct rs_socket_slot){0};
    RS_SLOTS_UNLOCK();
}
/* The calling thread ends: close the base it opened, and with it the sockets
 * it still has. */
static void rs_net_end(void *value)
{
    struct rs_net *net = value;
    if (!net || net->owner != FindTask(NULL)) return;
    if (net->base) CloseLibrary(net->base);
    rs_socket_forget(net);
    free(net);
}

/* The base the calling task may use, opened if there is none yet. */
static struct rs_net *rs_net_get(void)
{
    struct Task *me = FindTask(NULL);
    if (__atomic_load_n(&rs_net_main.shared, __ATOMIC_ACQUIRE)) return &rs_net_main;
    if (me == rs_net_main.owner && rs_net_main.base) return &rs_net_main;
    /* A task that is no pthread has no thread end to close a base at, and
       its thread-specific values can be the startup task's. */
    int foreign = me != rs_net_main.owner && pthread_equal(pthread_self(), 0);
    if (me != rs_net_main.owner && !foreign) {
        struct rs_net *own = rs_net_key_made ? pthread_getspecific(rs_net_key) : NULL;
        if (own) return own;
    }
    int wait = pthread_mutex_lock(&rs_net_mutex);
    if (wait) { errno = wait; return NULL; }
    struct rs_net *net = NULL;
    int error = 0, shared;
    if (rs_net_main.shared) net = &rs_net_main;     /* another task was first */
    else {
        struct rs_net *own = me == rs_net_main.owner ? &rs_net_main : calloc(1, sizeof *own);
        struct Library *base = own ? rs_net_open(&own->error, &shared) : NULL;
        if (!own) error = ENOMEM;
        else if (!base) error = ENETDOWN;
        else if (shared && !rs_net_main.base) {
            /* The program's base from now on, whoever opened it. */
            rs_net_main.base = SocketBase = base;
            __atomic_store_n(&rs_net_main.shared, 1, __ATOMIC_RELEASE);
            net = &rs_net_main;
        } else if (own == &rs_net_main) {
            own->base = SocketBase = base; net = own;
        } else if (foreign || !rs_net_key_made) {
            CloseLibrary(base); error = ENOTSUP;
        } else {
            own->base = base; own->owner = me; own->shared = shared;
            if ((error = pthread_setspecific(rs_net_key, own)) == 0) net = own;
            else CloseLibrary(base);
        }
        if (own != &rs_net_main && own != net) free(own);
    }
    pthread_mutex_unlock(&rs_net_mutex);
    if (!net) errno = error;
    return net;
}

static int rs_socket_drain(struct rs_net *net)
{
    if (!net->pending) return 0;
    struct Library *SocketBase = net->base;
    net->pending = 0;
    for (int i = 0; i < RS_SOCKET_SLOTS; i++) {
        struct rs_socket_slot *slot = &rs_socket_slots[i];
        RS_SLOTS_LOCK();
        int due = slot->net == net && slot->live && slot->pending == RS_CLOSING;
        RS_SLOTS_UNLOCK();
        if (!due) continue;
        if (CloseSocket(slot->raw) < 0) { net->pending = 1; errno = net->error; return -1; }
        rs_socket_drop(slot);
    }
    return 0;
}
static struct rs_net *rs_net_ready(void)
{
    struct rs_net *net = rs_net_get();
    return net && rs_socket_drain(net) == 0 ? net : NULL;
}
static int rs_socket_ready(void) { return rs_net_ready() ? 0 : -1; }

/* The slot of a descriptor, whoever owns it. */
static struct rs_socket_slot *rs_socket_slot(int fd)
{
    int i = fd - RS_SOCKET_TAG;
    if (!rs_socket_tagged(fd) || i >= RS_SOCKET_SLOTS || !rs_socket_slots[i].live || rs_socket_slots[i].pending) {
        errno = EBADF; return NULL;
    }
    return &rs_socket_slots[i];
}
/* The slot of a descriptor the calling task may use. */
static struct rs_socket_slot *rs_socket_mine(int fd)
{
    struct rs_socket_slot *slot = rs_socket_slot(fd);
    if (!slot) return NULL;
    if (!slot->net->shared && slot->net->owner != FindTask(NULL)) { errno = ENOTSUP; return NULL; }
    return rs_socket_drain(slot->net) < 0 ? NULL : slot;
}
/* A place for a new socket, taken before the stack is asked for one: several
 * threads may want the last place, on ABIv11 a socket too many damages
 * another, and a connection refused by accept has to stay in the queue. A
 * thread waiting in accept has its place already, as on Linux. */
static struct rs_socket_slot *rs_socket_place(struct rs_net *net)
{
    struct rs_socket_slot *place = NULL;
    int open = 0;
    RS_SLOTS_LOCK();
    for (int i = 0; i < RS_SOCKET_SLOTS; i++) {
        struct rs_socket_slot *slot = &rs_socket_slots[i];
        if (!slot->live) { if (!place) place = slot; }
        else if (slot->net == net) open++;
    }
    if (open >= RS_SOCKETS) place = NULL;
    if (place) *place = (struct rs_socket_slot){.net = net, .raw = -1, .live = 1, .pending = RS_MAKING, .status = O_RDWR};
    RS_SLOTS_UNLOCK();
    if (!place) errno = EMFILE;
    return place;
}
static long rs_net_result(struct rs_net *net, long result);
/* The stack's answer: the descriptor, or -1 and the place is free again. */
static int rs_socket_made(struct rs_socket_slot *place, int raw)
{
    struct rs_net *net = place->net;
    struct Library *SocketBase = net->base;
    if (raw >= 0 && raw < RS_SOCKET_NUMBERS) {
        RS_SLOTS_LOCK();
        place->raw = raw;
        place->pending = 0;
        RS_SLOTS_UNLOCK();
        return RS_SOCKET_TAG + (int)(place - rs_socket_slots);
    }
    if (raw >= 0) CloseSocket(raw);
    int error = errno;
    rs_socket_drop(place);
    /* Last, as a cancelled thread does not come back from it. */
    errno = error;
    if (raw < 0) return rs_net_result(net, raw);
    errno = EMFILE;
    return -1;
}

/* A thread cancelled while it waits in the stack gets EINTR, which Rust
 * answers by repeating the call. pthread cancels every thread still running
 * when the program ends and then waits for them, so such a thread has to
 * leave here. Its base goes first: thread-specific destructors do not run at
 * that point. Without a cancellation request the caller sees EINTR. */
static void rs_net_cancelled(void *unused)
{
    (void)unused;
    if (!rs_net_key_made || pthread_equal(pthread_self(), 0)) return;
    struct rs_net *own = pthread_getspecific(rs_net_key);
    if (own) { pthread_setspecific(rs_net_key, NULL); rs_net_end(own); }
}
static void rs_net_cancel_point(void)
{
    int saved = errno;
    pthread_cleanup_push(rs_net_cancelled, NULL);
    pthread_testcancel();
    pthread_cleanup_pop(0);
    errno = saved;
}
/* Give the result of a library call its errno. */
static long rs_net_result(struct rs_net *net, long result)
{
    if (result >= 0) return result;
    if (!net->shared) errno = net->error;
    if (errno == EINTR) rs_net_cancel_point();
    return result;
}

static ULONG rs_open_sockets(void)
{
    InitSemaphore(&rs_socket_lock);
    rs_net_main.owner = FindTask(NULL);
    rs_net_key_made = pthread_key_create(&rs_net_key, rs_net_end) == 0;
    if ((rs_net_main.base = SocketBase = rs_net_open(&rs_net_main.error, &rs_net_main.shared)) == NULL)
        rs_net_main.shared = 0;
    return TRUE;
}
static void rs_selector_shutdown(void);
static void rs_close_sockets(void)
{
    if (rs_net_main.base && !rs_net_main.shared) rs_socket_drain(&rs_net_main);
    rs_selector_shutdown();
    if (rs_net_main.base) {
        CloseLibrary(rs_net_main.base);
        rs_net_main.base = SocketBase = NULL;
        rs_net_main.shared = 0;
    }
}
ADD2INIT(rs_open_sockets, 10);
/* After pthread's exit function (0) has ended the other threads: they may be
 * waiting in the shared base. */
ADD2EXIT(rs_close_sockets, -1);

/* `net` and `raw` for the body; the library macros take the local base. */
#define NEEDSOCK struct rs_net *net = rs_net_ready(); if (!net) return -1; \
    struct Library *SocketBase = net->base
#define SOCKET_FD(s) struct rs_socket_slot *slot = rs_socket_mine(s); if (!slot) return -1; \
    struct rs_net *net = slot->net; struct Library *SocketBase = net->base; int raw = slot->raw; \
    (void)SocketBase; (void)raw

int rs_socket(int d, int t, int p) {
    NEEDSOCK;
    struct rs_socket_slot *place = rs_socket_place(net);
    return place ? rs_socket_made(place, socket(d, t, p)) : -1;
}
int rs_connect(int s, const struct sockaddr *a, socklen_t l) {
    SOCKET_FD(s);
    int rc = rs_net_result(net, connect(raw, (struct sockaddr *)a, l));
    slot->connecting = rc < 0 && errno == EINPROGRESS;
    return rc;
}
/* WaitSelect calls a socket writable when its connect() has failed, too;
 * poll() has to tell the two apart. Asking the stack clears the error, so it
 * is kept for the caller's own SO_ERROR. */
static int rs_connect_failed(struct rs_socket_slot *slot)
{
    if (slot->connecting) {
        struct Library *SocketBase = slot->net->base;
        LONG error = 0;
        socklen_t size = sizeof error;
        if (getsockopt(slot->raw, SOL_SOCKET, SO_ERROR, &error, &size) == 0) {
            slot->error = error;
            slot->connecting = 0;
        }
    }
    return slot->error != 0;
}
int rs_bind(int s, const struct sockaddr *a, socklen_t l) { SOCKET_FD(s); return rs_net_result(net, bind(raw, (struct sockaddr *)a, l)); }
int rs_listen(int s, int b) { SOCKET_FD(s); return rs_net_result(net, listen(raw, b)); }
int rs_accept(int s, struct sockaddr *a, socklen_t *l) {
    SOCKET_FD(s);
    struct rs_socket_slot *place = rs_socket_place(net);
    return place ? rs_socket_made(place, accept(raw, a, l)) : -1;
}
long rs_send(int s, const void *b, size_t n, int f) { SOCKET_FD(s); return rs_net_result(net, send(raw, b, n, f)); }
long rs_recv(int s, void *b, size_t n, int f) { SOCKET_FD(s); return rs_net_result(net, recv(raw, b, n, f)); }
long rs_sendto(int s, const void *b, size_t n, int f, const struct sockaddr *a, socklen_t l) {
    SOCKET_FD(s); return rs_net_result(net, sendto(raw, b, n, f, (struct sockaddr *)a, l));
}
long rs_recvfrom(int s, void *b, size_t n, int f, struct sockaddr *a, socklen_t *l) {
    SOCKET_FD(s); return rs_net_result(net, recvfrom(raw, b, n, f, a, l));
}
int rs_shutdown(int s, int how) { SOCKET_FD(s); return rs_net_result(net, shutdown(raw, how)); }
int rs_getsockname(int s, struct sockaddr *a, socklen_t *l) { SOCKET_FD(s); return rs_net_result(net, getsockname(raw, a, l)); }
int rs_getpeername(int s, struct sockaddr *a, socklen_t *l) { SOCKET_FD(s); return rs_net_result(net, getpeername(raw, a, l)); }
int rs_setsockopt(int s, int lv, int o, const void *v, socklen_t l) { SOCKET_FD(s); return rs_net_result(net, setsockopt(raw, lv, o, (void *)v, l)); }
int rs_getsockopt(int s, int lv, int o, void *v, socklen_t *l) {
    SOCKET_FD(s);
    if (lv == SOL_SOCKET && o == SO_ERROR && slot->error && v && l && *l >= (socklen_t)sizeof(int)) {
        *(int *)v = slot->error; *l = sizeof(int); slot->error = 0;
        return 0;
    }
    return rs_net_result(net, getsockopt(raw, lv, o, v, l));
}
int rs_closesocket(int s)
{
    struct rs_socket_slot *slot = rs_socket_slot(s);
    if (!slot) return -1;
    struct rs_net *net = NULL;
    int here = 0;
    /* Unusable from here on; of two tasks closing it, one gets EBADF. The
       base of another task is looked at under the lock only: that task may be
       ending, and its sockets with it. */
    RS_SLOTS_LOCK();
    int mine = slot->live && !slot->pending;
    if (mine) {
        net = slot->net;
        slot->pending = RS_CLOSING;
        here = net->shared || net->owner == FindTask(NULL);
        if (!here) net->pending = 1;
    }
    RS_SLOTS_UNLOCK();
    if (!mine) { errno = EBADF; return -1; }
    if (!here) return 0;
    struct Library *SocketBase = net->base;
    int rc = rs_net_result(net, CloseSocket(slot->raw));
    RS_SLOTS_LOCK();
    if (rc == 0) *slot = (struct rs_socket_slot){0}; else slot->pending = 0;
    RS_SLOTS_UNLOCK();
    return rc;
}

/* --- names ---------------------------------------------------------------
 * getaddrinfo exists only in newer stacks, so names are resolved with
 * gethostbyname (IPv4). Its answer lies in the library base; a base of its
 * own for every lookup keeps concurrent lookups apart and works from any
 * task, whichever way the program's sockets are arranged. */
struct rs_addrinfo { long flags, family, socktype, protocol; size_t addrlen; char *canon; struct sockaddr *addr; struct rs_addrinfo *next; };
void rs_freeaddrinfo(struct rs_addrinfo *a) { while (a) { struct rs_addrinfo *n = a->next; free(a->addr); free(a); a = n; } }
static int rs_addrinfo_add(struct rs_addrinfo ***tail, const void *address, unsigned short port, const struct rs_addrinfo *hints)
{
    struct sockaddr_in *sin = calloc(1, sizeof *sin);
    struct rs_addrinfo *ai = calloc(1, sizeof *ai);
    if (!sin || !ai) { free(sin); free(ai); return EAI_MEMORY; }
    sin->sin_len = sizeof *sin; sin->sin_family = AF_INET; sin->sin_port = htons(port);
    memcpy(&sin->sin_addr, address, sizeof sin->sin_addr);
    ai->family = AF_INET; ai->socktype = hints ? hints->socktype : SOCK_STREAM;
    ai->protocol = hints ? hints->protocol : 0; ai->addrlen = sizeof *sin; ai->addr = (struct sockaddr *)sin;
    **tail = ai; *tail = &ai->next;
    return 0;
}
/* Dotted decimal with four parts; anything else is a name. */
static int rs_ipv4(const char *s, unsigned char out[4])
{
    for (int part = 0; part < 4; part++) {
        int value = 0, digits = 0;
        while (*s >= '0' && *s <= '9' && digits < 3) { value = value * 10 + *s++ - '0'; digits++; }
        if (!digits || value > 255 || *s != (part < 3 ? '.' : 0)) return 0;
        out[part] = value;
        if (part < 3) s++;
    }
    return 1;
}
int rs_getaddrinfo(const char *node, const char *service, const struct rs_addrinfo *hints, struct rs_addrinfo **res)
{
    struct rs_addrinfo *head = NULL, **tail = &head;
    unsigned short port = service ? (unsigned short)atoi(service) : 0;
    unsigned char numeric[4] = {0, 0, 0, 0};
    int failed = 0;
    if (hints && hints->family != AF_UNSPEC && hints->family != AF_INET) return EAI_FAMILY;
    if (!node || rs_ipv4(node, numeric)) {
        if ((failed = rs_addrinfo_add(&tail, numeric, port, hints)) == 0) *res = head;
        return failed;
    }
    /* A second opening by the same task gives the base it already has. That
       one keeps its settings; only a new one gets an errno of this call. */
    LONG error = 0;
    struct Library *SocketBase = OpenLibrary("bsdsocket.library", 4);
    if (!SocketBase) { errno = ENETDOWN; return EAI_SYSTEM; }
    struct Task *me = FindTask(NULL);
    struct rs_net *own = me == rs_net_main.owner ? &rs_net_main
        : rs_net_key_made && !pthread_equal(pthread_self(), 0) ? pthread_getspecific(rs_net_key) : NULL;
    if (SocketBase != rs_net_main.base && (!own || SocketBase != own->base))
        SocketBaseTags(SBTM_SETVAL(SBTC_ERRNOPTR(sizeof(error))), (IPTR)&error, TAG_END);
    struct hostent *he = gethostbyname((char *)node);
    if (!he) {
        LONG why = 0;
        SocketBaseTags(SBTM_GETREF(SBTC_HERRNO), (IPTR)&why, TAG_END);
        failed = why == TRY_AGAIN ? EAI_AGAIN : why == NO_RECOVERY ? EAI_FAIL : why == NO_DATA ? EAI_NODATA : EAI_NONAME;
    } else if (he->h_addrtype != AF_INET) failed = EAI_FAMILY;
    else for (char **a = he->h_addr_list; *a && !failed; a++) failed = rs_addrinfo_add(&tail, *a, port, hints);
    if (!failed && !head) failed = EAI_NODATA;
    CloseLibrary(SocketBase);
    if (failed) { rs_freeaddrinfo(head); rs_net_cancel_point(); return failed; }
    *res = head;
    return 0;
}
const char *gai_strerror(int e)
{
    switch (e) {
    case EAI_AGAIN: return "temporary failure in name resolution";
    case EAI_FAIL: return "name server failure";
    case EAI_FAMILY: return "address family not supported";
    case EAI_MEMORY: return "out of memory";
    case EAI_NODATA: return "no address for this name";
    case EAI_NONAME: return "name not found";
    default: return "name resolution failed";
    }
}
int rs_gethostname(char *b, size_t n)
{
    if (!SocketBase) { strncpy(b, "aros", n); return 0; }
    NEEDSOCK; return rs_net_result(net, gethostname(b, n));
}
