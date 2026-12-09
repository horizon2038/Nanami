#include <assert.h>
#include <stdio.h>
#include <string.h>
#undef snprintf

struct app_pollfd { int fd; short events, revents; };
static unsigned long now, step;
static int saved_errno, socket_fail, connect_pending, option_error, option_short;
static int connect_fail, send_error, read_error, poll_interrupts, never_ready;
static int closed, sent_calls, read_calls, send_chunk, read_chunk;
static char sent[512];
static unsigned long sent_bytes, received;
static const char *reply;
static unsigned long stamp(void) { unsigned long value = now; now += step; return value; }
static int contains(const char *text, const char *part) { return strstr(text, part) != NULL; }
#define socket mock_socket
#define connect mock_connect
#define getsockopt mock_getsockopt
#define send mock_send
#define recv mock_recv
#define poll mock_poll
#define close mock_close
#define __errno_location mock_errno
int mock_poll(struct app_pollfd *, unsigned long, int);
int mock_close(int);
#include "../alter-linux/surf-host-pixels.h"

int *mock_errno(void) { return &saved_errno; }
int mock_socket(int domain, int type, int protocol) {
    assert(domain == 2 && type == (1 | 0x800) && protocol == 0);
    return socket_fail ? -1 : 7;
}
int mock_connect(int fd, const void *endpoint, unsigned int size) {
    const unsigned char *bytes = endpoint;
    assert(fd == 7 && size == 16);
    assert(bytes[2] == 0x46 && bytes[3] == 0xa6);
    assert(bytes[4] == 10 && bytes[5] == 0 && bytes[6] == 2 && bytes[7] == 2);
    if (connect_fail) { saved_errno = 22; return -1; }
    if (connect_pending) { saved_errno = 115; return -1; }
    return 0;
}
int mock_getsockopt(int fd, int level, int name, void *output, unsigned int *size) {
    assert(fd == 7 && level == 1 && name == 4 && *size == sizeof(int));
    *(int *)output = option_error;
    if (option_short) { *size = 1; }
    return 0;
}
int mock_poll(struct app_pollfd *item, unsigned long count, int timeout) {
    assert(count == 1 && item->fd == 7 && (item->events == 1 || item->events == 4));
    assert(timeout > 0 && timeout <= 1000);
    if (poll_interrupts) { --poll_interrupts; saved_errno = 4; return -1; }
    return never_ready ? 0 : 1;
}
long mock_send(int fd, const void *data, unsigned long size, int flags) {
    assert(fd == 7 && flags == 0x4000);
    ++sent_calls;
    if (send_error) { saved_errno = send_error; send_error = 0; return -1; }
    if (send_chunk && size > (unsigned long)send_chunk) { size = (unsigned long)send_chunk; }
    assert(sent_bytes + size < sizeof(sent));
    memcpy(sent + sent_bytes, data, size);
    sent_bytes += size;
    return (long)size;
}
long mock_recv(int fd, void *data, unsigned long size, int flags) {
    assert(fd == 7 && flags == 0);
    ++read_calls;
    if (read_error) { saved_errno = read_error; read_error = 0; return -1; }
    unsigned long remaining = strlen(reply) - received;
    if (size > remaining) { size = remaining; }
    if (read_chunk && size > (unsigned long)read_chunk) { size = (unsigned long)read_chunk; }
    memcpy(data, reply + received, size);
    received += size;
    return (long)size;
}
int mock_close(int fd) { assert(fd == 7); ++closed; return 0; }

static void reset(void) {
    now = 1; step = 1000000;
    saved_errno = socket_fail = connect_pending = option_error = option_short = 0;
    connect_fail = send_error = read_error = poll_interrupts = never_ready = 0;
    closed = sent_calls = read_calls = send_chunk = read_chunk = 0;
    sent_bytes = received = 0;
    memset(sent, 0, sizeof(sent));
    reply = "HTTP/1.0 200 OK\r\nContent-Length: 15\r\n\r\nnative-visible\n";
}

int main(void) {
    reset();
    assert(surf_host_pixel_ack("input", 0x3a9c57));
    assert(closed == 1 && strstr(sent, "GET /paint?stage=input&rgb=3a9c57 HTTP/1.0\r\n"));
    reset(); connect_pending = 1; send_chunk = 7; read_chunk = 3;
    poll_interrupts = 2; send_error = 11; read_error = 4;
    assert(surf_host_pixel_ack("focus", 0x237ca3));
    assert(closed == 1 && sent_calls > 1 && read_calls > 1);
    for (int error = 0; error < 4; ++error) {
        reset(); connect_pending = 1;
        if (error == 0) { socket_fail = 1; }
        if (error == 1) { connect_fail = 1; }
        if (error == 2) { option_error = 111; }
        if (error == 3) { option_short = 1; }
        assert(!surf_host_pixel_ack("click", 0xb53f6a));
        assert(closed == (error != 0) && sent_calls == 0);
    }
    const char *invalid[] = {"", "HTTP/1.0 500 Error\r\n\r\nnative-visible\n",
        "HTTP/1.0 200 OK\r\n\r\nok", "HTTP/1.0 204 OK\r\n\r\nnative-visible\n"};
    for (unsigned int i = 0; i < sizeof(invalid) / sizeof(invalid[0]); ++i) {
        reset(); reply = invalid[i];
        assert(!surf_host_pixel_ack("scroll", 0xbe8c19) && closed == 1);
    }
    reset(); send_error = 32;
    assert(!surf_host_pixel_ack("top", 0x1256a1) && closed == 1 && read_calls == 0);
    reset(); step = 46000000000UL;
    assert(!surf_host_pixel_ack("top", 0x1256a1) && closed == 1 && sent_calls == 0);
    reset(); now = 0;
    assert(!surf_host_pixel_ack("top", 0x1256a1) && closed == 0);
    reset(); now = ~0UL - 10;
    assert(!surf_host_pixel_ack("top", 0x1256a1) && closed == 0);
    reset(); never_ready = 1;
    assert(!surf_host_pixel_ack("top", 0x1256a1) && closed == 1 && sent_calls == 0);
    puts("SURF-HOST-PIXELS-TEST-PASS");
    return 0;
}
