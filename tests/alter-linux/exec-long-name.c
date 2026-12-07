/* The full executable path must survive bounded image-name/comm metadata. */
typedef unsigned long word;
extern long readlink(const char *, char *, word);
extern int prctl(int, ...);
extern int printf(const char *, ...);
int main(void) {
    char executable[128], comm[16];
    const char expected[] = "/usr/bin/nanami-executable-name-longer-than-24-bytes";
    long length = readlink("/proc/self/exe", executable, sizeof(executable));
    if (length != (long)sizeof(expected) - 1 || prctl(16, comm, 0UL, 0UL, 0UL) != 0) { return 1; }
    for (word index = 0; index < sizeof(expected) - 1; ++index) {
        if (executable[index] != expected[index]) { return 2; }
    }
    for (word index = 0; index < 15; ++index) {
        if (comm[index] != expected[9 + index]) { return 3; }
    }
    if (comm[15] != 0) { return 4; }
    printf("EXEC-LONG-NAME-PASS\n");
    return 0;
}
