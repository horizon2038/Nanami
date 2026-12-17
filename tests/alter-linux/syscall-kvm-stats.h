/* Diagnostic build only. Leave quiet intervals around each batch so the host
 * can sample vCPU counters after the start marker and before the end marker.
 * Check the guard length against the measured TSC frequency on the host. */
#include <arpa/inet.h>

static int marker_fd = -1;
static uint64_t batch_start;
enum { GUARD_TICKS = 480000000 };

static int start_markers(void) {
    if (getpid() == 1) return 1; /* Linux initramfs, serial console */
    marker_fd = socket(AF_INET, SOCK_DGRAM | SOCK_CLOEXEC, 0);
    return marker_fd >= 0;
}

static int marker(const char *phase, const char *label, uint64_t value) {
    char line[128];
    int len = snprintf(line, sizeof line, "KVM-BATCH %s %s %lu %u\n",
                       phase, label, value, GUARD_TICKS);
    if (len <= 0 || (size_t)len >= sizeof line) return 0;
    if (marker_fd < 0) return write(STDOUT_FILENO, line, len) == len;
    /* The test VM uses QEMU user networking with the default host address. */
    const struct sockaddr_in host = {
        .sin_family = AF_INET, .sin_port = htons(18087),
        .sin_addr.s_addr = htonl(0x0a000202),
    };
    return sendto(marker_fd, line, len, 0, (const struct sockaddr *)&host, sizeof host) == len;
}

static void quiet_interval(void) {
    uint64_t from = stamp();
    while (stamp() - from < GUARD_TICKS) {}
}

#define BEGIN_BATCH(label, count) do { \
    CHECK(marker("begin", label, count)); \
    quiet_interval(); \
    batch_start = stamp(); \
} while (0)

#define END_BATCH(label) do { \
    uint64_t duration = stamp() - batch_start; \
    quiet_interval(); \
    CHECK(marker("end", label, duration)); \
} while (0)
