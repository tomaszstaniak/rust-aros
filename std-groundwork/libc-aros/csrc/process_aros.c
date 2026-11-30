/* Child processes for std::process on AROS ABIv1.
 *
 * posixc's vfork cannot be used there, so a command runs through the shell:
 * rs_proc_run() calls SystemTagList() synchronously on the calling process
 * and returns when the command has ended. std calls it on a thread of its
 * own, one per child. A synchronous call leaves the three stream handles
 * with the caller, so descriptors of the parent can be lent to the child
 * and std closes its ends afterwards as on any other system.
 *
 * Environment changes and the working directory are set on the calling
 * process: the shell takes its local variables and its directory from the
 * process that starts it, and both end with the thread. */
#include <dos/dos.h>
#include <dos/dosextens.h>
#include <dos/dostags.h>
#include <dos/var.h>
#include <exec/tasks.h>
#include <proto/dos.h>
#include <proto/exec.h>
#include <errno.h>
#include <pthread.h>
#include <signal.h>
#include <stddef.h>
#include <sys/types.h>

#include "stream_aros.h"

int rs_fs_handle(int fd, long *handle);

enum { RS_PROC_STACK = 8 * 1024 * 1024 };

/* Never does anything. Its address and the token of a child are stored in
 * the child's Process structure, which is how rs_proc_break() finds it. */
static void rs_proc_exit_mark(IPTR result, IPTR data)
{
    (void)result;
    (void)data;
}

static LONG rs_proc_error(void)
{
    LONG error = IoErr();
    return error ? error : ERROR_ACTION_NOT_KNOWN;
}

/* Children that are running, for rs_proc_exit. */
enum { RS_PROC_MAX = 64 };
static const void *rs_proc_running[RS_PROC_MAX];
static pthread_mutex_t rs_proc_mutex = PTHREAD_MUTEX_INITIALIZER;
/* Set at the end of the program: no child is started any more. */
static int rs_proc_closed;

static int rs_proc_enter(const void *token)
{
    int slot = -1;
    pthread_mutex_lock(&rs_proc_mutex);
    for (int i = 0; i < RS_PROC_MAX && slot < 0 && !rs_proc_closed; ++i) {
        if (!rs_proc_running[i]) {
            rs_proc_running[i] = token;
            slot = i;
        }
    }
    pthread_mutex_unlock(&rs_proc_mutex);
    return slot;
}

static void rs_proc_leave(int slot)
{
    pthread_mutex_lock(&rs_proc_mutex);
    rs_proc_running[slot] = NULL;
    pthread_mutex_unlock(&rs_proc_mutex);
}

/* The DOS handle the child gets for a descriptor, or 0. A negative
 * descriptor stands for the parent's own stream with that number. A pipe
 * end of ours is lent as a handle of its own, noted in *lent. */
static BPTR rs_proc_stream(int fd, int number, BPTR *lent)
{
    long handle = 0;
    if (fd < 0)
        fd = number;
    if (rs_stream_tagged(fd))
        return *lent = rs_stream_lend(fd);
    if (rs_fs_handle(fd, &handle) != 0)
        return 0;
    return (BPTR)handle;
}

/* Returns 0 and the command's return code in *status, or a DOS error when
 * the command could not be started. */
long rs_proc_run(const char *command, const char *cwd, int fd_in, int fd_out, int fd_err,
                 const char *const *keys, const char *const *values, size_t count,
                 const void *token, int *status)
{
    struct Process *process = (struct Process *)FindTask(NULL);
    if (process->pr_Task.tc_Node.ln_Type != NT_PROCESS)
        return ERROR_OBJECT_WRONG_TYPE;

    APTR previous_window = process->pr_WindowPtr;
    BPTR directory = 0, previous_directory = 0, null_out = 0, null_err = 0;
    LONG error = 0;
    process->pr_WindowPtr = (APTR)-1;

    BPTR lent[3] = { 0, 0, 0 };
    const int slot = rs_proc_enter(token);
    if (slot < 0) {
        process->pr_WindowPtr = previous_window;
        return ERROR_NO_FREE_STORE;
    }
    BPTR input = rs_proc_stream(fd_in, 0, &lent[0]);
    BPTR output = rs_proc_stream(fd_out, 1, &lent[1]);
    BPTR errors = rs_proc_stream(fd_err, 2, &lent[2]);
    /* A missing input becomes NIL: inside SystemTagList. A missing output
     * would become a console window, so NIL: is opened here. */
    if (!output) {
        output = null_out = Open((CONST_STRPTR)"NIL:", MODE_NEWFILE);
        if (!output)
            goto failure;
    }
    if (!errors) {
        errors = null_err = Open((CONST_STRPTR)"NIL:", MODE_NEWFILE);
        if (!errors)
            goto failure;
    }

    if (cwd) {
        directory = Lock((CONST_STRPTR)cwd, SHARED_LOCK);
        if (!directory)
            goto failure;
        previous_directory = CurrentDir(directory);
    }
    for (size_t i = 0; i < count; ++i) {
        if (values[i]) {
            if (!SetVar((CONST_STRPTR)keys[i], (CONST_STRPTR)values[i], -1, GVF_LOCAL_ONLY))
                goto failure;
        } else {
            DeleteVar((CONST_STRPTR)keys[i], GVF_LOCAL_ONLY);
        }
    }

    {
        const struct TagItem tags[] = {
            { SYS_Input, (IPTR)input },
            { SYS_Output, (IPTR)output },
            { SYS_Error, (IPTR)errors },
            { SYS_Asynch, FALSE },
            { NP_StackSize, RS_PROC_STACK },
            { NP_ExitCode, (IPTR)rs_proc_exit_mark },
            { NP_ExitData, (IPTR)token },
            { TAG_DONE, 0 }
        };
        LONG result = SystemTagList((CONST_STRPTR)command, tags);
        if (result == -1)
            goto failure;
        *status = (int)result;
    }
    goto cleanup;

failure:
    error = rs_proc_error();
cleanup:
    if (directory) {
        CurrentDir(previous_directory);
        UnLock(directory);
    }
    if (null_out)
        Close(null_out);
    if (null_err)
        Close(null_err);
    if (lent[0])
        rs_stream_return(fd_in, lent[0]);
    if (lent[1])
        rs_stream_return(fd_out, lent[1]);
    if (lent[2])
        rs_stream_return(fd_err, lent[2]);
    rs_proc_leave(slot);
    process->pr_WindowPtr = previous_window;
    return error;
}

/* Sends the break signal to the shell that runs the child of this token.
 * Returns 1 when a process was found. A command honours it only when it
 * checks for Ctrl-C; AROS has no stronger request. */
int rs_proc_break(const void *token)
{
    int found = 0;
    Forbid();
    const ULONG last = MaxCli();
    for (ULONG number = 1; number <= last; ++number) {
        struct Process *child = FindCliProc(number);
        if (child && child->pr_ExitCode == (void (*)())rs_proc_exit_mark
            && child->pr_ExitData == (IPTR)token) {
            Signal(&child->pr_Task, SIGBREAKF_CTRL_C);
            found = 1;
            break;
        }
    }
    Permit();
    return found;
}

/* At the end of the program: the threads of running children execute this
 * program's code, so it may not be unloaded before they have returned.
 * Their pipes have been closed by now; ask each child to stop and wait. */
void rs_proc_exit(void)
{
    for (;;) {
        int running = 0;
        pthread_mutex_lock(&rs_proc_mutex);
        rs_proc_closed = 1;
        for (int i = 0; i < RS_PROC_MAX; ++i) {
            if (rs_proc_running[i]) {
                running = 1;
                rs_proc_break(rs_proc_running[i]);
            }
        }
        pthread_mutex_unlock(&rs_proc_mutex);
        if (!running)
            return;
        Delay(10);
    }
}

/* kill() for Rust. The ids std hands out for its children start at
 * RS_PROC_FIRST_ID and are the tokens above; any signal becomes a break,
 * signal 0 only asks whether the child is still there. Other ids go to
 * posixc. */
#define RS_PROC_FIRST_ID 0x40000000

int rs_proc_kill(pid_t pid, int sig)
{
    if (pid < RS_PROC_FIRST_ID)
        return kill(pid, sig);
    const void *token = (const void *)(IPTR)pid;
    int running = 0;
    pthread_mutex_lock(&rs_proc_mutex);
    for (int i = 0; i < RS_PROC_MAX; ++i)
        if (rs_proc_running[i] == token)
            running = 1;
    pthread_mutex_unlock(&rs_proc_mutex);
    if (!running) {
        errno = ESRCH;
        return -1;
    }
    if (sig)
        rs_proc_break(token);
    return 0;
}
