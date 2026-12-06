/* Repeated private/shared task teardown and user INT3 isolation, without libc. */
typedef unsigned long word;
extern long linux_call(long, word, word, word, word, word, word);
extern void signal_restorer(void);
extern void breakpoint(void);
extern long clone_vm_exit(void *);
enum { LIFETIMES = 1024 };
struct action { word handler, flags, restorer, mask; };
struct info { unsigned int signal, error; int code; unsigned int pad; unsigned char data[112]; };
static volatile int traps, bad_info;
static volatile unsigned char private_byte = 42;
static unsigned char child_stack[16384] __attribute__((aligned(16)));

static long call(long number, word a, word b, word c, word d) {
    return linux_call(number, a, b, c, d, 0, 0);
}
static void handler(int signal, struct info *info, void *context) {
    if (signal != 5 || info->signal != 5 || info->code != 128
        || *(word *)info->data != 0 || context == 0) {
        bad_info = 1;
    }
    traps++;
}
static int wait_child(long child, int expected) {
    int status = -1;
    return child > 0 && call(61, child, (word)&status, 0, 0) == child && status == expected;
}
int test_main(void) {
    struct action caught = { (word)handler, 4 | 0x04000000, (word)signal_restorer, 0 };
    if (call(13, 5, (word)&caught, 0, 8) != 0) { return 10; }
    breakpoint();
    if (traps != 1 || bad_info != 0) { return 11; }
    long child = call(57, 0, 0, 0, 0);
    if (child == 0) {
        struct action normal = { 0, 0, 0, 0 };
        if (call(13, 5, (word)&normal, 0, 8) != 0) { return 12; }
        breakpoint();
        return 13;
    }
    if (!wait_child(child, 5)) { return 14; }
    const char trapped[] = "TASK-TRAP-PASS\n";
    call(1, 1, (word)trapped, sizeof(trapped) - 1, 0);
    for (int i = 0; i < LIFETIMES; i++) {
        child = call(57, 0, 0, 0, 0);
        if (child == 0) {
            private_byte = 99;
            return 0;
        }
        if (!wait_child(child, 0) || private_byte != 42) { return 20; }
        child = clone_vm_exit(child_stack + sizeof(child_stack));
        if (!wait_child(child, 0) || private_byte != 42) { return 21; }
        if ((i + 1) % 256 == 0) {
            const char checkpoint[] = "TASK-LIFETIME-CHECKPOINT\n";
            call(1, 1, (word)checkpoint, sizeof(checkpoint) - 1, 0);
        }
    }
    const char pass[] = "TASK-LIFETIME-PASS\n";
    call(1, 1, (word)pass, sizeof(pass) - 1, 0);
    return 0;
}
