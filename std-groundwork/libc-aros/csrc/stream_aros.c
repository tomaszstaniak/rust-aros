/* Pipes for Rust on AROS ABIv1.
 *
 * The system PIPE: handler answers a read only when the whole requested
 * length has arrived or the writer has closed, so two programs cannot talk
 * to each other over it line by line. The pipes here answer a read with
 * what is there, as POSIX does.
 *
 * One process of our own (the owner) holds every pipe of the program and is
 * the only one to touch them. Each end is a number: the pipe's slot times
 * two, plus one for the write end. Rust sees an end as a descriptor in a
 * range of its own (RS_STREAM_TAG); a child program sees it as a DOS file
 * handle whose packets come to the owner (rs_stream_lend). Readers and
 * writers that have to wait stay queued in the owner until the other side
 * acts; nothing is polled.
 *
 * The owner runs code of this program, so it has to be gone before the
 * program is unloaded: rs_stream_exit closes every pipe and stops it. */
#include <dos/dos.h>
#include <dos/dosextens.h>
#include <dos/dostags.h>
#include <exec/lists.h>
#include <exec/memory.h>
#include <proto/dos.h>
#include <proto/exec.h>
#include <aros/symbolsets.h>
#include <errno.h>
#include <pthread.h>
#include <stddef.h>
#include <string.h>

#include "stream_aros.h"

enum { RS_ST_CREATE = 21001, RS_ST_READ, RS_ST_WRITE, RS_ST_CLOSE, RS_ST_SHUT, RS_ST_STOP, RS_ST_STATE };
enum { RS_ST_PIPES = 96, RS_ST_CAPACITY = 32768 };
/* Second results of our own packets. */
enum { RS_ST_AGAIN = 1, RS_ST_BROKEN = 2, RS_ST_BAD = 3 };

struct rs_pipe {
    int used;
    int open[2];            /* 0: read end, 1: write end */
    struct MinList readers; /* waiting packets, by their message node */
    struct MinList writers;
    size_t size;
    char *bytes;
};

static struct rs_pipe rs_pipes[RS_ST_PIPES];
static struct MsgPort *rs_stream_port;
static pthread_mutex_t rs_stream_start = PTHREAD_MUTEX_INITIALIZER;
/* Set by the owner when a child closed a handle it was lent. */
static volatile char rs_stream_ended[RS_ST_PIPES * 2];

static struct DosPacket *rs_first(struct MinList *list)
{
    struct Node *node = (struct Node *)list->mlh_Head;
    return node->ln_Succ ? (struct DosPacket *)node->ln_Name : NULL;
}

static void rs_finish(struct DosPacket *packet, SIPTR result, SIPTR second)
{
    Remove(&packet->dp_Link->mn_Node);
    ReplyPkt(packet, result, second);
}

static void rs_wait(struct MinList *list, struct DosPacket *packet)
{
    packet->dp_Arg5 = 0; /* bytes written so far, for a waiting writer */
    AddTail((struct List *)list, &packet->dp_Link->mn_Node);
}

/* Moves bytes between the buffer and the waiting packets until nothing
 * more can happen, then releases a pipe both ends of which are closed. */
static void rs_pump(struct rs_pipe *pipe)
{
    struct DosPacket *packet;
    int moved = 1;

    while (moved) {
        moved = 0;
        while (pipe->size && (packet = rs_first(&pipe->readers))) {
            size_t n = (size_t)packet->dp_Arg3;
            if (n > pipe->size)
                n = pipe->size;
            memcpy((void *)packet->dp_Arg2, pipe->bytes, n);
            pipe->size -= n;
            memmove(pipe->bytes, pipe->bytes + n, pipe->size);
            rs_finish(packet, n, 0);
            moved = 1;
        }
        while (pipe->open[0] && pipe->size < RS_ST_CAPACITY && (packet = rs_first(&pipe->writers))) {
            size_t done = (size_t)packet->dp_Arg5;
            size_t n = (size_t)packet->dp_Arg3 - done;
            if (n > RS_ST_CAPACITY - pipe->size)
                n = RS_ST_CAPACITY - pipe->size;
            memcpy(pipe->bytes + pipe->size, (const char *)packet->dp_Arg2 + done, n);
            pipe->size += n;
            packet->dp_Arg5 = done + n;
            if ((size_t)packet->dp_Arg5 == (size_t)packet->dp_Arg3)
                rs_finish(packet, packet->dp_Arg3, 0);
            moved = 1;
        }
    }
    if (!pipe->open[0]) {
        /* Nobody will read: writers fail, readers of a closed end too. */
        pipe->size = 0;
        while ((packet = rs_first(&pipe->writers)))
            rs_finish(packet, -1, packet->dp_Type == ACTION_WRITE ? ERROR_BREAK : RS_ST_BROKEN);
        while ((packet = rs_first(&pipe->readers)))
            rs_finish(packet, -1, packet->dp_Type == ACTION_READ ? ERROR_BREAK : RS_ST_BAD);
    }
    if (!pipe->open[1]) {
        /* End of file once the buffer is empty. */
        while (!pipe->size && (packet = rs_first(&pipe->readers)))
            rs_finish(packet, 0, 0);
        while ((packet = rs_first(&pipe->writers)))
            rs_finish(packet, -1, packet->dp_Type == ACTION_WRITE ? ERROR_BREAK : RS_ST_BAD);
    }
    if (!pipe->open[0] && !pipe->open[1]) {
        FreeVec(pipe->bytes);
        pipe->bytes = NULL;
        pipe->used = 0;
    }
}

static struct rs_pipe *rs_pipe_of(IPTR end, int side)
{
    if (end >= RS_ST_PIPES * 2 || (int)(end & 1) != side)
        return NULL;
    struct rs_pipe *pipe = &rs_pipes[end >> 1];
    return pipe->used && pipe->open[side] ? pipe : NULL;
}

/* Set when the program ends. A child still running then sees a plain end
 * of file on its input and has its output taken and dropped, as NIL: would:
 * an error here makes many programs stop with a requester. */
static int rs_draining;

static void rs_drain(struct rs_pipe *pipe)
{
    struct DosPacket *packet;
    while ((packet = rs_first(&pipe->readers)))
        rs_finish(packet, 0, 0);
    while ((packet = rs_first(&pipe->writers)))
        rs_finish(packet, packet->dp_Arg3, 0);
    pipe->size = 0;
}

static void rs_owner_read(struct DosPacket *packet, int local)
{
    if (rs_draining) {
        ReplyPkt(packet, 0, 0);
        return;
    }
    struct rs_pipe *pipe = rs_pipe_of(packet->dp_Arg1, 0);
    if (!pipe || packet->dp_Arg3 < 0) {
        ReplyPkt(packet, -1, local ? RS_ST_BAD : ERROR_OBJECT_WRONG_TYPE);
    } else if (!packet->dp_Arg3) {
        ReplyPkt(packet, 0, 0);
    } else if (local && packet->dp_Arg4 && !pipe->size && pipe->open[1]) {
        ReplyPkt(packet, -1, RS_ST_AGAIN);
    } else {
        rs_wait(&pipe->readers, packet);
        rs_pump(pipe);
    }
}

static void rs_owner_write(struct DosPacket *packet, int local)
{
    if (rs_draining) {
        ReplyPkt(packet, packet->dp_Arg3 < 0 ? 0 : packet->dp_Arg3, 0);
        return;
    }
    struct rs_pipe *pipe = rs_pipe_of(packet->dp_Arg1, 1);
    if (!pipe || packet->dp_Arg3 < 0) {
        ReplyPkt(packet, -1, local ? RS_ST_BAD : ERROR_OBJECT_WRONG_TYPE);
    } else if (!packet->dp_Arg3) {
        ReplyPkt(packet, 0, 0);
    } else if (!pipe->open[0]) {
        ReplyPkt(packet, -1, local ? RS_ST_BROKEN : ERROR_BREAK);
    } else if (local && packet->dp_Arg4) {
        /* Not waiting: take what fits now. */
        size_t n = (size_t)packet->dp_Arg3;
        if (n > RS_ST_CAPACITY - pipe->size)
            n = RS_ST_CAPACITY - pipe->size;
        if (!n || rs_first(&pipe->writers)) {
            ReplyPkt(packet, -1, RS_ST_AGAIN);
        } else {
            memcpy(pipe->bytes + pipe->size, (const void *)packet->dp_Arg2, n);
            pipe->size += n;
            ReplyPkt(packet, n, 0);
            rs_pump(pipe);
        }
    } else {
        rs_wait(&pipe->writers, packet);
        rs_pump(pipe);
    }
}

static void rs_owner_create(struct DosPacket *packet)
{
    if (rs_draining) {
        ReplyPkt(packet, -1, RS_ST_BAD);
        return;
    }
    for (int i = 0; i < RS_ST_PIPES; ++i) {
        struct rs_pipe *pipe = &rs_pipes[i];
        if (pipe->used)
            continue;
        pipe->bytes = AllocVec(RS_ST_CAPACITY, MEMF_ANY);
        if (!pipe->bytes)
            break;
        NEWLIST((struct List *)&pipe->readers);
        NEWLIST((struct List *)&pipe->writers);
        pipe->size = 0;
        pipe->open[0] = pipe->open[1] = pipe->used = 1;
        rs_stream_ended[i * 2] = rs_stream_ended[i * 2 + 1] = 0;
        ReplyPkt(packet, i, 0);
        return;
    }
    ReplyPkt(packet, -1, RS_ST_BAD);
}

static void rs_owner(void)
{
    struct Process *self = (struct Process *)FindTask(NULL);
    struct MsgPort *port = &self->pr_MsgPort;

    for (;;) {
        struct Message *message;
        WaitPort(port);
        while ((message = GetMsg(port))) {
            struct DosPacket *packet = (struct DosPacket *)message->mn_Node.ln_Name;
            IPTR end = packet->dp_Arg1;
            switch (packet->dp_Type) {
            case ACTION_READ:
                rs_owner_read(packet, 0);
                break;
            case ACTION_WRITE:
                rs_owner_write(packet, 0);
                break;
            case RS_ST_READ:
                rs_owner_read(packet, 1);
                break;
            case RS_ST_WRITE:
                rs_owner_write(packet, 1);
                break;
            case ACTION_END:
                /* A lent handle closed by the child. The end itself stays
                 * with the program, which closes it after the child. */
                if (end < RS_ST_PIPES * 2)
                    rs_stream_ended[end] = 1;
                ReplyPkt(packet, DOSTRUE, 0);
                break;
            case RS_ST_CLOSE:
                if (rs_draining) {
                    ReplyPkt(packet, DOSTRUE, 0);
                    break;
                }
                if (end < RS_ST_PIPES * 2 && rs_pipes[end >> 1].used && rs_pipes[end >> 1].open[end & 1]) {
                    rs_pipes[end >> 1].open[end & 1] = 0;
                    ReplyPkt(packet, DOSTRUE, 0);
                    rs_pump(&rs_pipes[end >> 1]);
                } else {
                    ReplyPkt(packet, DOSFALSE, RS_ST_BAD);
                }
                break;
            case RS_ST_CREATE:
                rs_owner_create(packet);
                break;
            case RS_ST_STATE:
                /* Whether this end is open, for fstat. */
                if (end < RS_ST_PIPES * 2 && rs_pipes[end >> 1].used && rs_pipes[end >> 1].open[end & 1])
                    ReplyPkt(packet, DOSTRUE, 0);
                else
                    ReplyPkt(packet, DOSFALSE, RS_ST_BAD);
                break;
            case RS_ST_SHUT:
            case RS_ST_STOP:
                rs_draining = 1;
                for (int i = 0; i < RS_ST_PIPES; ++i)
                    if (rs_pipes[i].used)
                        rs_drain(&rs_pipes[i]);
                if (packet->dp_Type == RS_ST_SHUT) {
                    ReplyPkt(packet, DOSTRUE, 0);
                    break;
                }
                for (int i = 0; i < RS_ST_PIPES; ++i) {
                    if (rs_pipes[i].used) {
                        FreeVec(rs_pipes[i].bytes);
                        rs_pipes[i].bytes = NULL;
                        rs_pipes[i].used = 0;
                    }
                }
                /* No task switch between the reply and the end of this
                 * process, so the caller may let the program be unloaded. */
                Forbid();
                ReplyPkt(packet, DOSTRUE, 0);
                return;
            default:
                ReplyPkt(packet, DOSFALSE, ERROR_ACTION_NOT_KNOWN);
                break;
            }
        }
    }
}

static struct MsgPort *rs_stream_owner(void)
{
    pthread_mutex_lock(&rs_stream_start);
    if (!rs_stream_port) {
        struct Process *owner = CreateNewProcTags(NP_Entry, (IPTR)rs_owner,
            NP_Name, (IPTR)"Rust pipes", NP_StackSize, 65536,
            NP_Input, 0, NP_Output, 0, NP_Error, 0,
            NP_CloseInput, FALSE, NP_CloseOutput, FALSE, NP_CloseError, FALSE,
            NP_CopyVars, FALSE, NP_WindowPtr, (IPTR)-1, TAG_DONE);
        if (owner)
            rs_stream_port = &owner->pr_MsgPort;
    }
    pthread_mutex_unlock(&rs_stream_start);
    return rs_stream_port;
}

/* Calls from the threads of the program. Once the program is ending they
 * no longer reach the owner: a read is an end of file, a write is taken
 * and dropped. rs_stream_exit waits for the calls already inside. */
static pthread_mutex_t rs_call_mutex = PTHREAD_MUTEX_INITIALIZER;
static int rs_call_closed;
static int rs_calls_inside;

static SIPTR rs_owner_call(LONG action, IPTR end, const void *bytes, SIPTR size, SIPTR flag, LONG *second)
{
    SIPTR result = DoPkt(rs_stream_port, action, end, (IPTR)bytes, size, flag, 0);
    *second = IoErr();
    return result;
}

static SIPTR rs_call(LONG action, IPTR end, const void *bytes, SIPTR size, SIPTR flag, LONG *second)
{
    pthread_mutex_lock(&rs_call_mutex);
    const int closed = rs_call_closed || !rs_stream_port;
    if (!closed)
        ++rs_calls_inside;
    pthread_mutex_unlock(&rs_call_mutex);
    if (closed) {
        *second = RS_ST_BAD;
        return action == RS_ST_READ ? 0 : action == RS_ST_WRITE ? size
             : action == RS_ST_CLOSE ? DOSTRUE : -1;
    }
    SIPTR result = rs_owner_call(action, end, bytes, size, flag, second);
    pthread_mutex_lock(&rs_call_mutex);
    --rs_calls_inside;
    pthread_mutex_unlock(&rs_call_mutex);
    return result;
}

static int rs_stream_errno(LONG second)
{
    return second == RS_ST_AGAIN ? EAGAIN : second == RS_ST_BROKEN ? EPIPE : EBADF;
}

/* Per-descriptor flags. Only the owner of a descriptor changes them. */
static volatile char rs_stream_nonblock[RS_ST_PIPES * 2];

int rs_stream_tagged(int fd)
{
    return fd >= RS_STREAM_TAG && fd < RS_STREAM_TAG + RS_ST_PIPES * 2;
}

int rs_stream_pipe(int fds[2])
{
    LONG second;
    if (!rs_stream_owner()) {
        errno = ENOMEM;
        return -1;
    }
    SIPTR slot = rs_call(RS_ST_CREATE, 0, NULL, 0, 0, &second);
    if (slot < 0) {
        errno = EMFILE;
        return -1;
    }
    rs_stream_nonblock[slot * 2] = rs_stream_nonblock[slot * 2 + 1] = 0;
    fds[0] = RS_STREAM_TAG + (int)slot * 2;
    fds[1] = fds[0] + 1;
    return 0;
}

long rs_stream_read(int fd, void *bytes, size_t size)
{
    LONG second;
    IPTR end = fd - RS_STREAM_TAG;
    if (size > 0x40000000)
        size = 0x40000000;
    SIPTR n = rs_call(RS_ST_READ, end, bytes, size, rs_stream_nonblock[end], &second);
    if (n < 0)
        errno = rs_stream_errno(second);
    return n;
}

long rs_stream_write(int fd, const void *bytes, size_t size)
{
    LONG second;
    IPTR end = fd - RS_STREAM_TAG;
    if (size > 0x40000000)
        size = 0x40000000;
    SIPTR n = rs_call(RS_ST_WRITE, end, bytes, size, rs_stream_nonblock[end], &second);
    if (n < 0)
        errno = rs_stream_errno(second);
    return n;
}

int rs_stream_close(int fd)
{
    LONG second;
    if (!rs_call(RS_ST_CLOSE, fd - RS_STREAM_TAG, NULL, 0, 0, &second)) {
        errno = EBADF;
        return -1;
    }
    return 0;
}

int rs_stream_open(int fd)
{
    LONG second;
    if (rs_call(RS_ST_STATE, fd - RS_STREAM_TAG, NULL, 0, 0, &second) != DOSTRUE) {
        errno = EBADF;
        return 0;
    }
    return 1;
}

int rs_stream_get_nonblock(int fd)
{
    return rs_stream_nonblock[fd - RS_STREAM_TAG];
}

void rs_stream_set_nonblock(int fd, int on)
{
    rs_stream_nonblock[fd - RS_STREAM_TAG] = on ? 1 : 0;
}

/* A DOS file handle on an end, for a child program. Give it back with
 * rs_stream_return once the child has ended. */
BPTR rs_stream_lend(int fd)
{
    struct FileHandle *handle = AllocDosObject(DOS_FILEHANDLE, NULL);
    if (!handle)
        return 0;
    handle->fh_Type = rs_stream_port;
    handle->fh_Arg1 = fd - RS_STREAM_TAG;
    rs_stream_ended[fd - RS_STREAM_TAG] = 0;
    return MKBADDR(handle);
}

void rs_stream_return(int fd, BPTR handle)
{
    /* Close writes out what the child left in the handle's buffer. A child
     * that closed the handle itself has freed it already. */
    if (!rs_stream_ended[fd - RS_STREAM_TAG])
        Close(handle);
}

void rs_proc_exit(void);

static void rs_stream_exit(void)
{
    /* Children hold handles on the owner and their threads run our code:
     * end their streams, wait for them, and only then stop the owner. */
    LONG second;
    pthread_mutex_lock(&rs_call_mutex);
    rs_call_closed = 1;
    pthread_mutex_unlock(&rs_call_mutex);
    if (!rs_stream_port) {
        rs_proc_exit();
        return;
    }
    rs_owner_call(RS_ST_SHUT, 0, NULL, 0, 0, &second);
    rs_proc_exit();
    for (;;) {
        pthread_mutex_lock(&rs_call_mutex);
        const int inside = rs_calls_inside;
        pthread_mutex_unlock(&rs_call_mutex);
        if (!inside)
            break;
        Delay(2);
    }
    rs_owner_call(RS_ST_STOP, 0, NULL, 0, 0, &second);
    rs_stream_port = NULL;
}
ADD2EXIT(rs_stream_exit, 5);
