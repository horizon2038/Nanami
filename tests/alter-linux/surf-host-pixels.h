/* Test-only host-display acknowledgement. No application or Kernel changes.
 * The returned interval includes network and screenshot-observation overhead;
 * it is an upper bound, not a hardware presentation timestamp. */
extern int socket(int, int, int);
extern int connect(int, const void *, unsigned int);
extern int getsockopt(int, int, int, void *, unsigned int *);
extern long send(int, const void *, unsigned long, int);
extern long recv(int, void *, unsigned long, int);
extern int *__errno_location(void);
extern int snprintf(char *, unsigned long, const char *, ...);

static int surf_gate_ready(int fd, short events, unsigned long deadline) {
    for (unsigned int attempt = 0; attempt < 128; ++attempt) {
        unsigned long now = stamp();
        if (now == 0 || now >= deadline) { return 0; }
        unsigned long milliseconds = (deadline - now + 999999UL) / 1000000UL;
        if (milliseconds > 1000) { milliseconds = 1000; }
        struct app_pollfd item = {fd, events, 0};
        int ready = poll(&item, 1, (int)milliseconds);
        if (ready > 0) { return 1; }
        if (ready < 0 && *__errno_location() != 4) { return 0; }
    }
    return 0;
}

static int surf_gate_prefix(const char *text, const char *prefix) {
    for (unsigned long i = 0; prefix[i] != 0; ++i) {
        if (text[i] != prefix[i]) { return 0; }
    }
    return 1;
}

static int surf_host_pixel_ack(const char *stage, unsigned long rgb) {
    const unsigned long timeout = 45000000000UL;
    unsigned long now = stamp();
    if (now == 0 || now > ~0UL - timeout) { return 0; }
    unsigned long deadline = now + timeout;
    /* Linux AF_INET / SOCK_STREAM | SOCK_NONBLOCK, fixed owned QEMU endpoint. */
    int fd = socket(2, 1 | 0x800, 0);
    if (fd < 0) { return 0; }
    struct {
        unsigned short family;
        unsigned char port[2], address[4], padding[8];
    } endpoint = {2, {0x46, 0xa6}, {10, 0, 2, 2}, {0}}; /* Port 18086. */
    int passed = 0;
    int connected = connect(fd, &endpoint, sizeof(endpoint));
    if (connected != 0) {
        if (*__errno_location() != 115 || !surf_gate_ready(fd, 4, deadline)) { goto done; }
        int error = 1;
        unsigned int bytes = sizeof(error);
        if (getsockopt(fd, 1, 4, &error, &bytes) != 0 || error != 0
            || bytes != sizeof(error)) { goto done; }
    }
    char request[256];
    int size = snprintf(request, sizeof(request),
        "GET /paint?stage=%s&rgb=%06lx HTTP/1.0\r\nHost: 10.0.2.2:18086\r\nConnection: close\r\n\r\n",
        stage, rgb);
    if (size <= 0 || (unsigned long)size >= sizeof(request)) { goto done; }
    unsigned long sent = 0;
    for (unsigned int attempt = 0; sent < (unsigned long)size && attempt < 128; ++attempt) {
        if (!surf_gate_ready(fd, 4, deadline)) { goto done; }
        /* MSG_NOSIGNAL; a failed observation must not kill the fixture. */
        long count = send(fd, request + sent, (unsigned long)size - sent, 0x4000);
        if (count < 0 && (*__errno_location() == 4 || *__errno_location() == 11)) { continue; }
        if (count <= 0 || (unsigned long)count > (unsigned long)size - sent) { goto done; }
        sent += (unsigned long)count;
    }
    if (sent != (unsigned long)size) { goto done; }
    char response[512] = {0};
    unsigned long used = 0;
    for (unsigned int attempt = 0; used < sizeof(response) - 1 && attempt < 128; ++attempt) {
        if (!surf_gate_ready(fd, 1, deadline)) { goto done; }
        long count = recv(fd, response + used, sizeof(response) - 1 - used, 0);
        if (count < 0 && (*__errno_location() == 4 || *__errno_location() == 11)) { continue; }
        if (count <= 0 || (unsigned long)count > sizeof(response) - 1 - used) { goto done; }
        used += (unsigned long)count;
        response[used] = 0;
        if ((surf_gate_prefix(response, "HTTP/1.0 200 ") || surf_gate_prefix(response, "HTTP/1.1 200 "))
            && contains(response, "\r\n\r\nnative-visible\n")) {
            passed = 1;
            break;
        }
    }
done:
    close(fd);
    return passed;
}
