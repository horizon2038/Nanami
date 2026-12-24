/* x86-64 Linux ABI. Run this identical static ELF under Linux and Alter.
 * Sample one raw entry at a time. Setups, checks and teardown are outside
 * the TSC brackets. Output is delayed until all samples have been collected. */
#define _GNU_SOURCE
#include <cpuid.h>
#include <errno.h>
#include <fcntl.h>
#include <limits.h>
#include <linux/futex.h>
#include <poll.h>
#include <sched.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/epoll.h>
#include <sys/mman.h>
#include <sys/socket.h>
#include <sys/stat.h>
#include <sys/syscall.h>
#include <sys/utsname.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>

#if !defined(__x86_64__)
#error This benchmark requires x86-64 Linux registers and TSC
#endif

static inline uint64_t stamp(void) {
    unsigned lo, hi;
    __asm__ volatile("lfence; rdtsc; lfence" : "=a"(lo), "=d"(hi) :: "memory");
    return ((uint64_t)hi << 32) | lo;
}

static inline long raw(long nr, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    __asm__ volatile("syscall" : "+a"(nr)
        : "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9)
        : "rcx", "r11", "memory", "cc");
    return nr;
}

#define CALL(n,a,b,c) raw(SYS_##n,(long)(a),(long)(b),(long)(c),0,0,0)
#define CHECK(ok) do { if (!(ok)) { \
    printf("BENCH-ERROR line=%d check=%s result=%ld\n", __LINE__, #ok, result); \
    return 1; \
} } while (0)

enum { FAST = 2048, IO = 1024, VM = 256, WARM = 48 };
struct row {
    const char *name;
    int count;
    uint64_t values[FAST];
};
static struct row rows[48];
static size_t used;
static long result;
static int guest_cpu = -1;
static unsigned checks;

#ifdef BENCH_BARE_METAL
#ifdef BENCH_KVM_STATS
#error Physical measurements cannot use the KVM observer
#endif
static unsigned vendor_b, vendor_d, vendor_c, signature, topology;

/* Linux CPU numbers and Alpha core indices may differ. Compare hardware IDs.
 * Use full APIC IDs on machines with an extended topology leaf. */
static int physical_cpu(void) {
    unsigned max, a, b, c, d;
    __cpuid(0, max, vendor_b, vendor_c, vendor_d);
    __cpuid(1, signature, b, c, d);
    if (c & (1u << 31)) return 0;
    const unsigned leaves[] = {0x1f, 0xb};
    for (unsigned i = 0; i < sizeof leaves / sizeof *leaves; ++i) {
        if (max < leaves[i]) continue;
        __cpuid_count(leaves[i], 0, a, b, c, d);
        if (b & 0xffff) {
            topology = leaves[i];
            return 1;
        }
    }
    if (__get_cpuid_max(0x80000000, NULL) >= 0x8000001e) {
        __cpuid(0x80000001, a, b, c, d);
        if (c & (1u << 22)) topology = 0x8000001e;
    }
    return 1;
}
#endif

static unsigned apic_id(void) {
    unsigned a, b, c, d;
#ifdef BENCH_BARE_METAL
    if (topology) {
        __cpuid_count(topology, 0, a, b, c, d);
        return topology == 0x8000001e ? a : d;
    }
#endif
    __cpuid(1, a, b, c, d);
    return b >> 24;
}

/* Check placement outside the timed region, including runs without sched_getcpu. */
static int placement_ok(void) {
    if (guest_cpu < 0) return 1;
    ++checks;
    result = apic_id();
    return result == guest_cpu;
}

static uint64_t now_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts)) return 0;
    return (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
}

static int order(const void *x, const void *y) {
    uint64_t a = *(const uint64_t *)x, b = *(const uint64_t *)y;
    return (a > b) - (a < b);
}

#ifdef BENCH_KVM_STATS
#include "syscall-kvm-stats.h"
#else
#define BEGIN_BATCH(label, n) ((void)0)
#define END_BATCH(label) ((void)0)
#endif

/* Nearest-rank percentiles are per boot. Do not pool p99 across boots. */
#define RUN(label, n, prepare, op, ok, cleanup) do { \
    _Static_assert((n) > 0 && (n) <= FAST, "array capacity"); \
    CHECK(used < sizeof rows / sizeof *rows); \
    struct row *row = &rows[used++]; \
    row->name = label; row->count = (n); \
    CHECK(placement_ok()); \
    BEGIN_BATCH(label, (n) + WARM); \
    for (int i = -WARM; i < (n); ++i) { \
        prepare; \
        uint64_t before = stamp(); \
        long value = (op); \
        uint64_t after = stamp(); \
        result = value; \
        CHECK((ok) && after >= before); \
        if (i >= 0) row->values[i] = after - before; \
        cleanup; \
    } \
    END_BATCH(label); \
    CHECK(placement_ok()); \
} while (0)
#define SIMPLE(label,n,op,ok) RUN(label,n,(void)0,op,ok,(void)0)

static int measure(const char *path) {
    char data[4096], out[64], in[64];
    struct stat st;
    struct statx sx;
    struct utsname uts;
    struct timespec ts;
    unsigned int futex = 1;
    int sockets[2];
    int fd = open(path, O_RDONLY | O_CLOEXEC);
    int zero = open("/dev/zero", O_RDONLY);
    int discard = open("/dev/null", O_WRONLY);
    CHECK(fd >= 0 && zero >= 0 && discard >= 0);
    CHECK(fstat(fd, &st) == 0 && st.st_size == 65536);
    CHECK(socketpair(AF_UNIX, SOCK_STREAM, 0, sockets) == 0);
    struct pollfd pollfd = { .fd = sockets[1], .events = POLLIN };
    struct iovec send_iov[] = {{out, 16}, {out + 16, 48}};
    struct iovec recv_iov[] = {{in, 32}, {in + 32, 32}};
    struct msghdr msg = {.msg_iov = recv_iov, .msg_iovlen = 2};
    int epfd = epoll_create1(0);
    struct epoll_event event = {.events = EPOLLIN, .data.fd = sockets[1]};
    CHECK(epfd >= 0 && epoll_ctl(epfd, EPOLL_CTL_ADD, sockets[1], &event) == 0);
    memset(out, 0x5a, sizeof(out));
    memset(rows, 0, sizeof(rows));
    long pid = CALL(getpid,0,0,0);
    long tid = CALL(gettid,0,0,0);
    long uid = CALL(getuid,0,0,0);
    long brk0 = CALL(brk,0,0,0);
    CHECK(pid > 0 && tid > 0 && uid >= 0 && brk0 > 0);
    uint64_t ns0 = now_ns(), t0 = stamp();

#ifdef BENCH_KVM_STATS
    CHECK(guest_cpu >= 0 && start_markers());
    BEGIN_BATCH("cpuid_control", FAST);
    for (int i = 0; i < FAST; ++i) {
        unsigned a, b, c, d;
        __cpuid(1, a, b, c, d);
        CHECK((int)(b >> 24) == guest_cpu);
    }
    END_BATCH("cpuid_control");
#endif
    SIMPLE("timer_floor", FAST, 0, value == 0);
    SIMPLE("getpid", FAST, CALL(getpid,0,0,0), value == pid);
    SIMPLE("gettid", FAST, CALL(gettid,0,0,0), value == tid);
    SIMPLE("getuid", FAST, CALL(getuid,0,0,0), value == uid);
    SIMPLE("brk_query", FAST, CALL(brk,0,0,0), value == brk0);
    SIMPLE("clock_gettime_raw", FAST, CALL(clock_gettime,CLOCK_MONOTONIC,&ts,0),
           value == 0 && ts.tv_nsec >= 0 && ts.tv_nsec < 1000000000);
    SIMPLE("uname", IO, CALL(uname,&uts,0,0), value == 0 && uts.sysname[0]);
    SIMPLE("futex_wait_mismatch", IO, CALL(futex,&futex,FUTEX_WAIT_PRIVATE,0), value == -EAGAIN);
    SIMPLE("fcntl_getfd", FAST, CALL(fcntl,fd,F_GETFD,0), value == FD_CLOEXEC);
    SIMPLE("read_zero_4096", IO, CALL(read,zero,data,sizeof(data)), value == 4096 && !data[4095]);
    SIMPLE("write_null_64", FAST, CALL(write,discard,out,sizeof(out)), value == 64);
    SIMPLE("writev_null_64", IO, CALL(writev,discard,send_iov,2), value == 64);
    SIMPLE("poll_empty", IO, CALL(poll,&pollfd,1,0), value == 0 && !pollfd.revents);
    SIMPLE("epoll_wait_empty", IO, raw(SYS_epoll_wait,epfd,(long)&event,1,0,0,0), value == 0);
    SIMPLE("recvmsg_eagain", IO, CALL(recvmsg,sockets[1],&msg,MSG_DONTWAIT), value == -EAGAIN);
    CHECK(write(sockets[0], out, 64) == 64);
    SIMPLE("poll_ready", IO, CALL(poll,&pollfd,1,0), value == 1 && (pollfd.revents & POLLIN));
    CHECK(read(sockets[1], in, 64) == 64 && !memcmp(out, in, 64));
    RUN("writev_unix_64", IO, out[0] = (char)i, CALL(writev,sockets[0],send_iov,2),
        value == 64, CHECK(read(sockets[1], in, 64) == 64 && !memcmp(out, in, 64)));
    RUN("recvmsg_unix_64", IO,
        { out[0] = (char)i; CHECK(write(sockets[0], out, 64) == 64); },
        CALL(recvmsg,sockets[1],&msg,MSG_DONTWAIT),
        value == 64 && msg.msg_flags == 0 && !memcmp(out, in, 64), (void)0);
    SIMPLE("fstat", IO, CALL(fstat,fd,&st,0), value == 0 && st.st_size == 65536);
    SIMPLE("newfstatat", IO, CALL(newfstatat,AT_FDCWD,path,&st), value == 0 && st.st_size == 65536);
    SIMPLE("statx", IO, raw(SYS_statx,AT_FDCWD,(long)path,0,STATX_BASIC_STATS,(long)&sx,0),
           value == 0 && (sx.stx_mask & STATX_SIZE) && sx.stx_size == 65536);
    RUN("openat", IO, (void)0, CALL(openat,AT_FDCWD,path,O_RDONLY | O_CLOEXEC),
        value >= 0, CHECK(close((int)value) == 0));
    RUN("close", IO, int file = open(path, O_RDONLY), CALL(close,file,0,0), value == 0, (void)0);
    RUN("read_file_832", IO, CHECK(lseek(fd,0,SEEK_SET) == 0), CALL(read,fd,data,832),
        value == 832 && data[831] == 'N', (void)0);
    SIMPLE("pread64_file_4096", IO, CALL(pread64,fd,data,4096), value == 4096 && data[4095] == 'N');
    const int flags = MAP_PRIVATE | MAP_ANONYMOUS;
    RUN("mmap_anon_4096", VM, (void)0, raw(SYS_mmap,0,4096,3,flags,-1,0),
        value > 0, CHECK(munmap((void *)value, 4096) == 0));
    RUN("mmap_anon_2m", 64, (void)0, raw(SYS_mmap,0,2097152,3,flags,-1,0),
        value > 0, CHECK(munmap((void *)value, 2097152) == 0));
    RUN("mmap_file_64k", VM, (void)0, raw(SYS_mmap,0,65536,PROT_READ,MAP_PRIVATE,fd,0),
        value > 0 && *(volatile char *)value == 'N', CHECK(munmap((void *)value,65536) == 0));
#ifdef BENCH_FILE_LIFECYCLE
    /* Both file rows read one byte. Only the complete cycle times that read. */
    long file_va;
    RUN("munmap_file_touched_64k", VM, {
        file_va = raw(SYS_mmap,0,65536,PROT_READ,MAP_PRIVATE,fd,0);
        CHECK(file_va > 0 && *(volatile char *)file_va == 'N');
    }, CALL(munmap,file_va,65536,0), value == 0, (void)0);
    RUN("file_map_read_unmap_64k", VM, (void)0, ({
        file_va = raw(SYS_mmap,0,65536,PROT_READ,MAP_PRIVATE,fd,0);
        file_va > 0 && *(volatile char *)file_va == 'N' ? CALL(munmap,file_va,65536,0) : -1L;
    }), value == 0, (void)0);
#endif
    void *page = mmap(NULL,4096,3,flags,-1,0);
    CHECK(page != MAP_FAILED);
    *(volatile char *)page = 42;
    RUN("mprotect_ro_4096", VM, (void)0, CALL(mprotect,page,4096,PROT_READ), value == 0,
        CHECK(mprotect(page,4096,3) == 0));
    CHECK(munmap(page,4096) == 0);
    RUN("munmap_4096", VM, page = mmap(NULL,4096,3,flags,-1,0),
        CALL(munmap,page,4096,0), page != MAP_FAILED && value == 0, (void)0);
#ifdef BENCH_VM_WORKER
    /* Keep the standard 31-row series comparable. MAP_NORESERVE disables
     * the guest's adaptive one-page prefault for the demand-only case. */
    RUN("first_write_4096", VM, {
            page = mmap(NULL,4096,3,flags | MAP_NORESERVE,-1,0);
            CHECK(page != MAP_FAILED);
        }, (*(volatile char *)page = 42), value == 42 && !((volatile char *)page)[4095],
        CHECK(munmap(page,4096) == 0));
    RUN("munmap_dirty_4096", VM, {
            page = mmap(NULL,4096,3,flags,-1,0);
            CHECK(page != MAP_FAILED && !*(volatile char *)page);
            ((volatile char *)page)[4095] = 17;
        }, CALL(munmap,page,4096,0), value == 0, (void)0);
    RUN("map_write_unmap_4096", VM, (void)0, ({
            volatile char *p = (void *)raw(SYS_mmap,0,4096,3,flags,-1,0);
            CHECK((long)p > 0);
            *p = 29;
            CHECK(!p[4095] && *p == 29);
            CALL(munmap,p,4096,0);
        }), value == 0, (void)0);
#endif
    /* Only the parent contributes a sample. Reap the child before the next call. */
    RUN("fork_parent", 64, (void)0, CALL(fork,0,0,0),
        value >= 0, {
            if (value == 0) _exit(0);
            int status;
            CHECK(waitpid((int)value, &status, 0) == value && status == 0);
        });

#ifdef BENCH_FORK_WAIT
    RUN("fork_and_wait", 256, (void)0, ({
            long child = CALL(fork,0,0,0);
            if (child == 0) _exit(13);
            int status = 0;
            CHECK(child > 0 && waitpid((int)child, &status, 0) == child);
            status;
        }), value == (13 << 8), (void)0);
#endif
    uint64_t t1 = stamp(), ns1 = now_ns();
    CHECK(ns0 && ns1 > ns0 && t1 > t0);
#ifdef BENCH_BARE_METAL
    printf("PHYSICAL vendor=%08x%08x%08x signature=%08x topology=%08x\n",
           vendor_b, vendor_d, vendor_c, signature, topology);
#endif
    if (guest_cpu >= 0) printf("PLACEMENT apic=%d checks=%u\n", guest_cpu, checks);
    printf("COUNTER ticks=%lu ns=%lu warmup=%d kernel=%s release=%s\n",
           t1 - t0, ns1 - ns0, WARM, uts.sysname, uts.release);
    for (size_t j = 0; j < used; j++) {
        struct row *r = &rows[j];
        unsigned n = r->count;
        uint64_t *v = r->values, sum = 0;
        qsort(v, n, sizeof(*v), order);
        for (unsigned k = 0; k < n; k++) sum += v[k];
        printf("ROW %s %u %lu %lu %lu %lu %lu %lu\n", r->name, n, v[0],
               v[(n-1)/2], v[(95*n-1)/100], v[(99*n-1)/100], v[n-1], sum);
    }
    puts("SYSCALL-LATENCY-PASS");
    return 0;
}

int main(int argc, char **argv) {
#ifdef BENCH_BARE_METAL
    if (!physical_cpu()) {
        puts("BENCH-ERROR CPUID reports a hypervisor, physical measurement refused");
        return 1;
    }
    const char *id_string = getenv("BENCH_APIC_ID");
    CHECK(id_string && *id_string);
    char *end;
    long id = strtol(id_string, &end, 10);
    CHECK(!*end && id >= 0 && id <= INT_MAX);
    guest_cpu = (int)id;
#else
    const char *cpu = getenv("BENCH_GUEST_CPU");
    if (cpu) {
        char *end;
        long id = strtol(cpu, &end, 10);
        CHECK(*cpu && !*end && id >= 0 && id < 256);
        guest_cpu = (int)id;
        /* On Nanami, Alpha sets the affinity when it creates the PCB. */
        if (getpid() == 1 && !strcmp(argv[0], "/init")) {
            cpu_set_t mask;
            CPU_ZERO(&mask);
            CPU_SET(guest_cpu, &mask);
            CHECK(sched_setaffinity(0, sizeof mask, &mask) == 0);
        }
    }
#endif
    int status = measure(argc > 1 ? argv[1] : "/usr/local/bin/latency.dat");
    fflush(stdout);
    if (getpid() == 1 && !strcmp(argv[0], "/init")) {
        for (;;) pause();
    }
    return status;
}
