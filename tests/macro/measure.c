// Guest supervisor for a local, immutable plan. The reporting channel is output-only.
#define _GNU_SOURCE
#include <arpa/inet.h>
#include <cpuid.h>
#include <errno.h>
#include <fcntl.h>
#include <inttypes.h>
#include <netinet/tcp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef MACRO_SCOPE
#include <sys/prctl.h>
#endif
#include <sys/resource.h>
#include <sys/stat.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

static int report_fd;

static uint64_t clock_ns(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) exit(125);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static inline uint64_t cycles(void) {
    uint32_t lo, hi;
    __asm__ volatile("lfence; rdtsc; lfence" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
}

static unsigned cpu(void) {
    unsigned a, b, c, d;
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

static void send_all(const void *data, size_t size) {
    while (size) {
        ssize_t n = write(report_fd, data, size);
        if (n < 0 && errno == EINTR) continue;
        if (n <= 0) exit(123);
        data = (const char *)data + n;
        size -= n;
    }
}

static void connect_report(void) {
    const struct sockaddr_in host = {
        .sin_family = AF_INET, .sin_port = htons(18092),
        .sin_addr.s_addr = inet_addr("10.0.2.2")
    };
    for (int i = 0; i < 80; ++i) {
        int fd = socket(AF_INET, SOCK_STREAM | SOCK_CLOEXEC, 0);
        if (fd >= 0 && connect(fd, (const struct sockaddr *)&host, sizeof(host)) == 0) {
            int yes = 1;
            setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &yes, sizeof(yes));
            report_fd = fd;
            return;
        }
        if (fd >= 0) close(fd);
        usleep(125000);
    }
    exit(124);
}

static long micros(struct timeval t) { return t.tv_sec * 1000000L + t.tv_usec; }

// Output samples are sent outside the measured interval. Raw binary payloads
// go to a separate path and are checked by an independent Debian command.
static void transmit(const char *path) {
    char bytes[4096], header[128];
    int fd = open(path, O_RDONLY);
    struct stat st;
    if (fd < 0 || fstat(fd, &st)) exit(122);
    size_t n = st.st_size > (off_t)sizeof(bytes) ? sizeof(bytes) : (size_t)st.st_size;
    size_t used = 0;
    while (used < n) {
        ssize_t got = read(fd, bytes + used, n - used);
        if (got <= 0) exit(121);
        used += got;
    }
    close(fd);
    int len = snprintf(header, sizeof(header), "FILE %ld %zu\n", (long)st.st_size, used);
    send_all(header, len);
    send_all(bytes, used);
}

#ifdef MACRO_SCOPE
// Diagnostic-only transport for the existing owner-checked Alter ledger.
// On Linux both PR_SET_NAME calls succeed and there is no ledger.
static int start_scope(void) {
    if (prctl(PR_SET_NAME, "nscope.time", 0UL, 0UL, 0UL)) exit(110);
    int duplicate = prctl(PR_SET_NAME, "nscope.time", 0UL, 0UL, 0UL);
    if (!duplicate) return 0;
    if (errno != EINVAL) exit(111);
    return 1;
}

static void send_scope(int enabled) {
    static uint64_t report[8+2*513];
    if (enabled) {
        if (prctl(0x4e530001, report, sizeof(report), 0UL, 0UL) != (int)sizeof(report))
            exit(112);
        send_all("SCOPE 8272\n", 11);
        send_all((const char *)report, sizeof(report));
    } else {
        send_all("SCOPE 0\n", 8);
    }
}
#endif

static void measure(unsigned seq, char **argv) {
    char message[512];
    const char *out = "/tmp/macro.stdout", *err = "/tmp/macro.stderr";
    int input = open("/dev/null", O_RDONLY);
    int output = open(out, O_CREAT|O_TRUNC|O_WRONLY, 0600);
    int errors = open(err, O_CREAT|O_TRUNC|O_WRONLY, 0600);
    if (input < 0 || output < 0 || errors < 0) exit(120);
    struct rusage usage = {0};
    int status = -1;
    int len = snprintf(message, sizeof(message), "BEGIN %u\n", seq);
    send_all(message, len);
#ifdef MACRO_SCOPE
    int selected = argv[0][0] == '@';
    if (selected) ++argv[0];
    int enabled = selected && start_scope();
#endif
    unsigned first = cpu();
    uint64_t start_ns = clock_ns(), start = cycles();
    pid_t child = fork();
    if (!child) {
        if (dup2(input, 0) < 0 || dup2(output, 1) < 0 || dup2(errors, 2) < 0) _exit(126);
        close(input);
        close(output);
        close(errors);
        char *env[] = {"PATH=/usr/bin:/bin:/usr/sbin:/sbin", "LC_ALL=C", "TZ=UTC",
                       "HOME=/root", "USER=root", "TMPDIR=/tmp", NULL};
        execve(argv[0], argv, env);
        perror("execve");
        _exit(127);
    }
    if (child > 0) {
        pid_t waited;
        do waited = wait4(child, &status, 0, &usage); while (waited < 0 && errno == EINTR);
        if (waited != child) status = -1;
    }
    uint64_t end = cycles(), stop_ns = clock_ns();
    unsigned last = cpu();
#ifdef MACRO_SCOPE
    if (selected && prctl(PR_SET_NAME, "nscope.stop", 0UL, 0UL, 0UL)) exit(113);
#endif
    len = snprintf(message, sizeof(message),
                   "END %u %d %" PRIu64 " %" PRIu64 " %" PRIu64 " %" PRIu64
                   " %u %u %ld %ld %ld %ld %ld %ld %ld %ld %ld\n",
                   seq, status, start, end, start_ns, stop_ns, first, last,
                   micros(usage.ru_utime), micros(usage.ru_stime), usage.ru_maxrss,
                   usage.ru_minflt, usage.ru_majflt, usage.ru_nvcsw, usage.ru_nivcsw,
                   usage.ru_inblock, usage.ru_oublock);
    send_all(message, len);
    close(input);
    close(output);
    close(errors);
    transmit(out);
    transmit(err);
#ifdef MACRO_SCOPE
    send_scope(enabled);
#endif
}

int main(void) {
    static char line[8192];
    // Ensure closed stdio slots in a headless OCI session cannot alias the plan.
    for (int i = 0; i < 3; ++i)
        if (fcntl(i, F_GETFD) < 0 && open("/dev/null", O_RDWR) != i) return 115;
    FILE *plan = fopen("/etc/macro-plan", "re");
    if (!plan || chdir("/tmp")) return 116;
    connect_report();
#ifdef MACRO_SCOPE
    send_all("READY 2\n", 8);
#else
    send_all("READY 1\n", 8);
#endif
    unsigned seq = 0;
    while (fgets(line, sizeof(line), plan)) {
        char *end = strchr(line, '\n');
        if (!end) return 117;
        *end = 0;
        char *args[64], *cursor = line;
        size_t argc = 0;
        while (cursor && argc < 63) args[argc++] = strsep(&cursor, "\t");
        args[argc] = NULL;
        if (cursor || !argc) return 118;
#ifdef MACRO_SCOPE
        if (args[0][0] != '/' && strncmp(args[0], "@/", 2)) return 118;
#else
        if (args[0][0] != '/') return 118;
#endif
        measure(seq++, args);
    }
    if (ferror(plan)) return 119;
    fclose(plan);
    sync();
    send_all("DONE\n", 5);
    close(report_fd);
    for (;;) pause();
}
