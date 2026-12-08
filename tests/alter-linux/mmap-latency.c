/* Integer-only two-process experiment: an independent task's progress
 * intervals (getpid + monotonic) while a sibling performs one private mmap.
 * Sparse ELF-shaped files isolate backing/metadata from download/rendering.
 * This is elapsed latency, not CPU accounting or an application benchmark. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static const char path[] = "/tmp/nanami-mmap-latency.bin";
static unsigned char header[176];
struct control {
    volatile word done;
    volatile word map_ns;
    volatile word failed;
};
struct observation {
    word count;
    word total;
    word maximum;
    word over_1ms;
    word over_10ms;
    word over_100ms;
};
static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}
static void output(const char *text, word bytes) {
    call(1, 1, (word)text, bytes, 0);
}
#define TEXT(value) output(value, sizeof(value) - 1)
static void number(word value) {
    char buffer[24];
    word length = 0;
    do {
        buffer[length++] = '0' + value % 10;
        value /= 10;
    } while (value != 0);
    for (word i = 0; i < length / 2; ++i) {
        char byte = buffer[i];
        buffer[i] = buffer[length - i - 1];
        buffer[length - i - 1] = byte;
    }
    output(buffer, length);
}
static word now(void) {
    word value[2] = {0, 0};
    if (call(228, 1, (word)value, 0, 0) != 0) {
        return 0;
    }
    return value[0] * 1000000000UL + value[1];
}
static int sample(struct observation *observation, word *previous) {
    if (*previous == 0 || call(39, 0, 0, 0, 0) <= 0) {
        return 0;
    }
    word after = now();
    if (after < *previous) {
        return 0;
    }
    // Timestamp continuity is essential: the next clock request can itself
    // wait behind mmap. Starting a fresh clock bracket would hide that wait.
    word elapsed = after - *previous;
    *previous = after;
    observation->count += 1;
    observation->total += elapsed;
    if (elapsed > observation->maximum) {
        observation->maximum = elapsed;
    }
    observation->over_1ms += elapsed >= 1000000;
    observation->over_10ms += elapsed >= 10000000;
    observation->over_100ms += elapsed >= 100000000;
    return 1;
}
static void report(const struct observation *observation) {
    TEXT(" samples="); number(observation->count);
    TEXT(" total_ns="); number(observation->total);
    TEXT(" max_ns="); number(observation->maximum);
    TEXT(" over_1ms="); number(observation->over_1ms);
    TEXT(" over_10ms="); number(observation->over_10ms);
    TEXT(" over_100ms="); number(observation->over_100ms);
    TEXT("\n");
}
static void put(word offset, word value, word bytes) {
    for (word i = 0; i < bytes; ++i) {
        header[offset + i] = (unsigned char)(value >> (i * 8));
    }
}
static long file(word size) {
    long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
    if (fd < 0) {
        return -1;
    }
    header[0] = 0x7f; header[1] = 'E'; header[2] = 'L'; header[3] = 'F';
    header[4] = 2; header[5] = 1; header[6] = 1;
    put(16, 3, 2); put(18, 62, 2); put(20, 1, 4); put(24, 4096, 8);
    put(32, 64, 8); put(52, 64, 2); put(54, 56, 2); put(56, 2, 2);
    put(64, 1, 4); put(68, 4, 4); put(96, 4096, 8); put(104, 4096, 8); put(112, 4096, 8);
    put(120, 1, 4); put(124, 5, 4); put(128, 4096, 8); put(136, 4096, 8);
    put(152, size - 4096, 8); put(160, size - 4096, 8); put(168, 4096, 8);
    const unsigned char last = 0xb7;
    if (call(77, fd, size, 0, 0) != 0
        || call(18, fd, (word)header, sizeof(header), 0) != sizeof(header)
        || call(18, fd, (word)&last, 1, size - 1) != 1) {
        call(3, fd, 0, 0, 0);
        return -1;
    }
    return fd;
}
static int measure(long fd, word size, struct control *control, word repeat, word chunk) {
    int ready[2];
    int start[2];
    if (call(22, (word)ready, 0, 0, 0) != 0 || call(22, (word)start, 0, 0, 0) != 0) {
        return 0;
    }
    control->done = 0; control->failed = 0; control->map_ns = 0;
    long child = call(57, 0, 0, 0, 0);
    if (child < 0) {
        return 0;
    }
    if (child == 0) {
        char byte = 'x';
        call(3, ready[0], 0, 0, 0); call(3, start[1], 0, 0, 0);
        if (call(1, ready[1], (word)&byte, 1, 0) != 1
            || call(0, start[0], (word)&byte, 1, 0) != 1) {
            control->failed = 1;
        } else {
            word before = now();
            long address;
            word rounded = (size + 4095) & ~4095UL;
            if (chunk == 0) {
                address = linux_call(9, 0, size, 1, 2, fd, 0);
            } else {
                // An experimental service-work bound, not an application
                // workaround: compare the same uncached (>64MiB) backing with
                // useful 2MiB-aligned pieces and unchanged total file bytes.
                address = linux_call(9, 0, rounded, 0, 0x22, (word)-1, 0);
                if (address >= 0) {
                    for (word offset = 0; offset < rounded; offset += chunk) {
                        word bytes = rounded - offset;
                        if (bytes > chunk) {
                            bytes = chunk;
                        }
                        if (linux_call(9, (word)address + offset, bytes, 1, 2 | 16, fd, offset)
                            != address + (long)offset) {
                            address = -1;
                            break;
                        }
                    }
                }
            }
            word after = now();
            control->map_ns = after - before;
            control->done = 1;
            // Keep later validation faults and whole-range munmap outside the
            // observer's interval. Otherwise that unrelated cleanup can queue
            // ahead of its last clock/getpid request and look like mmap cost.
            if (call(0, start[0], (word)&byte, 1, 0) != 1) {
                control->failed = 1;
            }
            if (address < 0 || before == 0 || after < before) {
                control->failed = 1;
            } else {
                volatile unsigned char *bytes = (void *)address;
                if (bytes[0] != 0x7f || bytes[size - 1] != 0xb7
                    || bytes[size / 2] != 0 || bytes[rounded - 1] != 0
                    || call(11, address, rounded, 0, 0) != 0) {
                    control->failed = 1;
                }
            }
        }
        control->done = 1;
        call(60, control->failed, 0, 0, 0);
        return 0;
    }
    call(3, ready[1], 0, 0, 0); call(3, start[0], 0, 0, 0);
    char byte = 0;
    if (call(0, ready[0], (word)&byte, 1, 0) != 1) {
        return 0;
    }
    struct observation observation = {0};
    // Start BEFORE waking the mapper, and always record a first interval,
    // even if the mapper completes before this task next gets scheduled.
    word begin = now();
    word previous = begin;
    if (call(1, start[1], (word)&byte, 1, 0) != 1) {
        return 0;
    }
    do {
        if (!sample(&observation, &previous) || observation.count > 100000
            || previous - begin > 60000000000UL) {
            call(62, child, 9, 0, 0);
            return 0;
        }
    } while (control->done == 0);
    if (call(1, start[1], (word)&byte, 1, 0) != 1) {
        return 0;
    }
    int status = -1;
    if (call(61, child, (word)&status, 0, 0) != child || status != 0 || control->failed != 0) {
        return 0;
    }
    call(3, ready[0], 0, 0, 0); call(3, start[1], 0, 0, 0);
    TEXT("MMAP-LATENCY bytes="); number(size);
    TEXT(" repeat="); number(repeat);
    TEXT(" chunk="); number(chunk);
    TEXT(" map_ns="); number(control->map_ns);
    report(&observation);
    return 1;
}
int test_main(void) {
    long shared = linux_call(9, 0, 4096, 3, 0x21, (word)-1, 0);
    if (shared < 0) {
        return 1;
    }
    struct observation idle = {0};
    word previous = now();
    for (word i = 0; i < 512; ++i) {
        if (!sample(&idle, &previous)) {
            return 2;
        }
    }
    TEXT("MMAP-LATENCY idle=true"); report(&idle);
    const word sizes[] = {512UL * 1024 + 17, 4UL * 1024 * 1024 + 17,
        32UL * 1024 * 1024 + 17, 96UL * 1024 * 1024 + 17};
    for (word i = 0; i < sizeof(sizes) / sizeof(sizes[0]); ++i) {
        long fd = file(sizes[i]);
        if (fd < 0) {
            return 3;
        }
        if (sizes[i] > 64UL * 1024 * 1024) {
            // ABBA then BAAB, not all whole calls followed by all pieces.
            const word chunks[] = {0, 1, 1, 0, 1, 0, 0, 1};
            for (word repeat = 0; repeat < sizeof(chunks) / sizeof(chunks[0]); ++repeat) {
                if (!measure(fd, sizes[i], (struct control *)shared, repeat, chunks[repeat] * 2UL * 1024 * 1024)) {
                    return 6;
                }
            }
        } else if (!measure(fd, sizes[i], (struct control *)shared, 0, 0)
            || !measure(fd, sizes[i], (struct control *)shared, 1, 0)) {
            return 3;
        }
        if (call(3, fd, 0, 0, 0) != 0) {
            return 4;
        }
    }
    if (call(11, shared, 4096, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) {
        return 5;
    }
    TEXT("MMAP-LATENCY-PASS\n");
    return 0;
}
