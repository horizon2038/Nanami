/* Check raw x86-64 Linux replies with and without unsupported syscall tracing. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);

int test_main(void) {
    long pid = linux_call(39, 0, 0, 0, 0, 0, 0);
    if (pid <= 0) return 1;
    for (word i = 0; i < 8; ++i) {
        /* Use an unassigned number so the check survives new syscall support. */
        if (linux_call(0x7ffffffe, i, 0, 0, 0, 0, 0) != -38) return 2;
        if (linux_call(39, 0, 0, 0, 0, 0, 0) != pid) return 3;
    }
    return 0;
}
