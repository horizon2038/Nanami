/* Integer-only native coverage for indexed automatic mmap reservations. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
static const word page = 4096;
static word ordinary[96];
static word files[64];
static const char path[] = "/tmp/nanami-vma-gaps.bin";
static const unsigned char pattern[] = { 0x19, 0x37, 0x58, 0x91 };

static long call(long n, word a, word b, word c, word d) {
    return linux_call(n, a, b, c, d, 0, 0);
}

int test_main(void) {
    const word length = 512 * 2 * page;
    long reserved = linux_call(9, 0, length, 0, 0x22, (word)-1, 0);
    if (reserved < 0 || call(11, reserved, length, 0, 0) != 0) {
        return 1;
    }
    word arena = (word)reserved;
    /* Alternating mapped pages and holes keep more than 128 disjoint VMAs.
       The reserved interval was empty before its exact fixed replacements. */
    for (word i = 0; i < 512; ++i) {
        word address = arena + 2 * i * page;
        if (linux_call(9, address, page, 3, 0x32, (word)-1, 0) != (long)address) {
            return 2;
        }
        *(volatile word *)address = i + 0x13570000;
    }
    long fd = call(2, (word)path, 2 | 64 | 512, 0600, 0);
    if (fd < 0 || call(1, fd, (word)pattern, sizeof(pattern), 0) != sizeof(pattern)) {
        return 3;
    }
    for (word i = 0; i < 64; ++i) {
        long address = linux_call(9, 0, page, 1, 2, fd, 0);
        if (address < 0 || *(volatile unsigned char *)address != pattern[0]) {
            return 4;
        }
        files[i] = (word)address;
    }
    for (word i = 0; i < 96; ++i) {
        long address = linux_call(9, 0, 8 * page, 3, 0x22, (word)-1, 0);
        if (address < 0) {
            return 5;
        }
        ordinary[i] = (word)address;
        *(volatile word *)address = i + 0x24680000;
    }
    long large = linux_call(9, 0, (1UL << 21) + page, 3, 0x22, (word)-1, 0);
    if (large < 0 || ((word)large & ((1UL << 21) - 1)) != 0) {
        return 6;
    }
    *(volatile word *)large = 0x76543210;
    /* No indexed selection may overlap another VMA. Check every retained
       marker, including after unrelated unmaps compact the address index. */
    for (word i = 0; i < 96; ++i) {
        if (*(volatile word *)ordinary[i] != i + 0x24680000
            || call(11, ordinary[i], 8 * page, 0, 0) != 0) {
            return 7;
        }
    }
    for (word i = 0; i < 512; ++i) {
        word address = arena + 2 * i * page;
        if (*(volatile word *)address != i + 0x13570000
            || call(11, address, page, 0, 0) != 0) {
            return 8;
        }
    }
    for (word i = 0; i < 64; ++i) {
        volatile unsigned char *bytes = (void *)files[i];
        if (bytes[0] != pattern[0] || bytes[page - 1] != 0
            || call(11, files[i], page, 0, 0) != 0) {
            return 9;
        }
    }
    if (*(volatile word *)large != 0x76543210
        || call(11, large, (1UL << 21) + page, 0, 0) != 0
        || call(3, fd, 0, 0, 0) != 0 || call(87, (word)path, 0, 0, 0) != 0) {
        return 10;
    }
    static const char pass[] = "VMA-GAPS-PASS anonymous=true file=true aligned=true compacted=true\n";
    return call(1, 1, (word)pass, sizeof(pass) - 1, 0) == sizeof(pass) - 1 ? 0 : 11;
}
