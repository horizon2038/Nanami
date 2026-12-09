/* Exercise the receive filter with the real API header and existing mocks. */
#define NANAMI_TCG_RECEIVE
#define main legacy_tcg_test_main
#include "tcg-profile-test.c"
#undef main

static void reset_receive(size_t capacity) {
    setup(capacity, capacity);
    atomic_store(&receive_filter.receiving, false);
    atomic_store(&receive_filter.invalid, false);
    atomic_store(&receive_filter.begins, 0);
    atomic_store(&receive_filter.ends, 0);
}
static struct qemu_plugin_tb marker_block(bool begin, bool corrupt) {
    struct qemu_plugin_tb tb = {0};
    tb.count = 1;
    tb.pc = begin ? 0x9000 : 0xa000;
    tb.insns[0].physical = tb.pc;
    tb.insns[0].bytes_count = 10;
    tb.insns[0].bytes[0] = 0x49;
    tb.insns[0].bytes[1] = 0xbb;
    const char *cookie = begin ? "NRXBEGIN" : "NRXEND!!";
    memcpy(tb.insns[0].bytes + 2, cookie, 8);
    if (corrupt) { tb.insns[0].bytes[9] ^= 1; }
    translate(&tb, NULL);
    return tb;
}
static void cross_vcpu_filter_excludes_outside_work_and_rejects_cookie_lookalikes(void) {
    reset_receive(8);
    struct qemu_plugin_tb begin = marker_block(true, false);
    struct qemu_plugin_tb end = marker_block(false, false);
    struct qemu_plugin_tb bad = marker_block(true, true);
    struct qemu_plugin_tb task = block(0x1000, 0x2000, 0x90);
    execute(&task, 0, 100);
    execute(&bad, 0, 1);
    assert(!atomic_load(&receive_filter.receiving));
    assert(sum_counter(0) == 0);
    assert(strcmp(command("begin\n"), "OK begin\n") == 0);
    execute(&begin, 1, 1);
    execute(&task, 2, 7);
    execute(&end, 1, 1);
    execute(&task, 3, 100);
    assert(strcmp(command("end\n"), "OK end\n") == 0);
    assert(profile.blocks[3].count == 7);
    assert(sum_counter(0) == 8); /* Seven task TBs plus the end-marker TB. */
    output_contains("receive-only=1 marker-begins=1 marker-ends=1 marker-invalid=0");
    output_contains("complete=1 invalid=0");
    teardown();
}
static void incomplete_nested_and_untracked_receives_refuse_acceptance(void) {
    for (int kind = 0; kind < 4; ++kind) {
        reset_receive(4);
        assert(strcmp(command("begin\n"), "OK begin\n") == 0);
        if (kind != 0) { receive_marker(0, (void *)(uintptr_t)1); }
        if (kind == 1) { receive_marker(0, (void *)(uintptr_t)1); }
        if (kind != 2) { receive_marker(0, NULL); }
        if (kind == 3) { receive_marker(0, NULL); }
        assert(strcmp(command("end\n"), "ERR invalid-state-or-command\n") == 0);
        output_contains("complete=1 invalid=1");
        teardown();
    }
    reset_receive(1);
    struct qemu_plugin_tb first = block(0x1000, 0x2000, 0x90);
    (void)first;
    struct qemu_plugin_tb overflow = block(0x3000, 0x4000, 0x90);
    assert(overflow.callback == NULL && profile.invalid && profile.dropped == 1);
    assert(strcmp(command("begin\n"), "ERR invalid-state-or-command\n") == 0);
    teardown();
}
int main(void) {
    cross_vcpu_filter_excludes_outside_work_and_rejects_cookie_lookalikes();
    incomplete_nested_and_untracked_receives_refuse_acceptance();
    puts("TCG receive filter tests passed");
    return 0;
}
