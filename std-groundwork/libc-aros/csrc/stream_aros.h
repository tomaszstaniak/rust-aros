/* Pipes of our own for ABIv1; see stream_aros.c. */
#ifndef RS_STREAM_AROS_H
#define RS_STREAM_AROS_H

#include <dos/dos.h>
#include <stddef.h>

/* Descriptors of pipe ends start here; sockets start at 0x40000000. */
#define RS_STREAM_TAG 0x20000000

int rs_stream_tagged(int fd);
int rs_stream_pipe(int fds[2]);
long rs_stream_read(int fd, void *bytes, size_t size);
long rs_stream_write(int fd, const void *bytes, size_t size);
int rs_stream_close(int fd);
int rs_stream_open(int fd);
int rs_stream_get_nonblock(int fd);
void rs_stream_set_nonblock(int fd, int on);
BPTR rs_stream_lend(int fd);
void rs_stream_return(int fd, BPTR handle);

#endif
