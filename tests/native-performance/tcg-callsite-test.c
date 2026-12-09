#define NANAMI_TCG_CALLSITE
#define NANAMI_CALLSITE_PC UINT64_C(0x777000)
#define NANAMI_CALLSITE_PC2 UINT64_C(0x777100)
#define main profile_model_main
#include "tcg-profile-test.c"
#undef main

struct qemu_plugin_register { uint64_t value; bool valid, short_read; };
static struct qemu_plugin_register registers[CALLSITE_REGS];
static size_t register_reads, memory_reads, hooks;
static bool memory_valid = true;
static qemu_plugin_vcpu_udata_cb_t entry_callback;
static void *entry_site;

GArray *qemu_plugin_get_registers(void) {
    GArray *array = g_array_new(false, false, sizeof(qemu_plugin_reg_descriptor));
    for (size_t i = 0; i < CALLSITE_REGS; ++i) {
        qemu_plugin_reg_descriptor descriptor = {.handle = &registers[i], .name = callsite_names[i]};
        g_array_append_val(array, descriptor);
    }
    return array;
}
bool qemu_plugin_read_register(struct qemu_plugin_register *handle, GByteArray *buffer) {
    ++register_reads;
    if (!handle->valid) { return false; }
    unsigned char bytes[8];
    for (size_t i = 0; i < 8; ++i) { bytes[i] = handle->value >> (i * 8); }
    g_byte_array_append(buffer, bytes, handle->short_read ? 4 : 8);
    return true;
}
bool qemu_plugin_read_memory_vaddr(uint64_t address, GByteArray *buffer, size_t bytes) {
    ++memory_reads;
    assert(address == registers[3].value && bytes == 8);
    if (!memory_valid) { return false; }
    const unsigned char value[8] = {0x88,0x77,0x66,0x55,0x44,0x33,0x22,0x11};
    g_byte_array_append(buffer, value, sizeof(value));
    return true;
}
uint64_t qemu_plugin_insn_vaddr(const struct qemu_plugin_insn *insn) {
    return insn->virtual_address;
}
void qemu_plugin_register_vcpu_init_cb(qemu_plugin_id_t id, qemu_plugin_vcpu_udata_cb_t cb, void *data) {
    (void)id; (void)data; assert(cb == callsite_init);
}
void qemu_plugin_register_vcpu_insn_exec_cb(struct qemu_plugin_insn *insn,
    qemu_plugin_vcpu_udata_cb_t cb, enum qemu_plugin_cb_flags flags, void *site) {
    assert(flags == QEMU_PLUGIN_CB_R_REGS && cb == callsite_enter);
    assert((uintptr_t)site == insn->virtual_address);
    entry_callback = cb; entry_site = site; ++hooks;
}

int main(void) {
    assert(profile_model_main() == 0);
    setup(4, 4);
    for (size_t i = 0; i < CALLSITE_REGS; ++i) {
        registers[i] = (struct qemu_plugin_register){.value = UINT64_C(0x123456789abcdef0) + i, .valid = true};
    }
    if (NANAMI_CALLSITE_SAMPLE_STRIDE != 1 || CALLSITE_MIN_BYTES != 65536) {
        registers[2].value = CALLSITE_MIN_BYTES;
        callsite_init(0, NULL);
        assert(begin_phase());
        uint64_t stride = NANAMI_CALLSITE_SAMPLE_STRIDE;
        callsite_enter(0, (void *)(uintptr_t)NANAMI_CALLSITE_PC);
        assert(callsite_used == 1 && callsite_samples[0].valid == 255);
        size_t reads = register_reads, memory = memory_reads;
        for (uint64_t i = 1; i < stride; ++i) {
            callsite_enter(0, (void *)(uintptr_t)NANAMI_CALLSITE_PC);
        }
        assert(callsite_used == 1 && register_reads == reads && memory_reads == memory);
        callsite_enter(0, (void *)(uintptr_t)NANAMI_CALLSITE_PC);
        assert(callsite_used == 2 && register_reads == 2 * reads && memory_reads == 2 * memory);
        while (callsite_used < CALLSITE_LIMIT) {
            callsite_enter(0, (void *)(uintptr_t)NANAMI_CALLSITE_PC);
        }
        reads = register_reads; memory = memory_reads;
        callsite_enter(0, (void *)(uintptr_t)NANAMI_CALLSITE_PC);
        assert(callsite_after_limit == 1 && register_reads == reads && memory_reads == memory);
        callsite_export();
        char configuration[160];
        snprintf(configuration, sizeof(configuration),
            "limit=128 min-bytes=%u stride=%" PRIu64 " samples=128", CALLSITE_MIN_BYTES, stride);
        fflush(profile.output);
        rewind(profile.output);
        char header[512];
        assert(fgets(header, sizeof(header), profile.output) != NULL);
        assert(strstr(header, configuration) != NULL);
        assert(fseek(profile.output, 0, SEEK_END) == 0);
        assert(export_phase(true));
        callsite_enter(0, (void *)(uintptr_t)NANAMI_CALLSITE_PC);
        assert(register_reads == reads && memory_reads == memory);
        callsite_finish(); teardown();
        puts("TCG-CALLSITE-CONFIG-TEST-PASS periodic=true bounds=true no-between-sample-reads=true");
        return 0;
    }
    registers[2].value = CALLSITE_MIN_BYTES - 1;
    callsite_init(0, NULL);
    struct qemu_plugin_tb tb = {.count = 2};
    tb.insns[1].virtual_address = NANAMI_CALLSITE_PC;
    memcpy(tb.insns[1].bytes, (unsigned char[]){0xc5,0xf9,0x6e,0xc6}, 4);
    callsite_translate(&tb); assert(hooks == 1);
    tb.insns[1].bytes[0] = 0x90;
    callsite_translate(&tb); assert(hooks == 1);
    tb.insns[1].virtual_address = NANAMI_CALLSITE_PC + 4;
    memcpy(tb.insns[1].bytes, (unsigned char[]){0xc5,0xf9,0x6e,0xc6}, 4);
    callsite_translate(&tb); assert(hooks == 1);
    tb.insns[1].virtual_address = NANAMI_CALLSITE_PC2;
    callsite_translate(&tb); assert(hooks == 2 && (uintptr_t)entry_site == NANAMI_CALLSITE_PC2);
    entry_callback(0, entry_site); assert(register_reads == 0);
    assert(begin_phase());
    entry_callback(0, entry_site); assert(callsite_used == 0 && register_reads == 1);
    registers[2].value = CALLSITE_MIN_BYTES;
    entry_callback(0, entry_site);
    assert(callsite_used == 1 && callsite_samples[0].valid == 255);
    assert(callsite_samples[0].pc == NANAMI_CALLSITE_PC2);
    assert(callsite_samples[0].args[0] == registers[0].value);
    assert(callsite_samples[0].return_pc == UINT64_C(0x1122334455667788));
    registers[5].valid = false; memory_valid = false;
    entry_callback(0, entry_site);
    assert(callsite_used == 2 && callsite_samples[1].valid == 95);
    assert(callsite_samples[1].args[5] == 0 && callsite_samples[1].return_pc == 0);
    registers[2].short_read = true;
    entry_callback(0, entry_site);
    assert(callsite_used == 2 && callsite_failures == 1);
    callsite_export();
    output_contains("# callsite-v1 diagnostic-only=1 overflow=0 limit=128 min-bytes=65536 stride=1 samples=2");
    registers[2].short_read = false;
    entry_callback(64, entry_site); assert(callsite_used == 2);
    while (callsite_used < CALLSITE_LIMIT) { entry_callback(0, entry_site); }
    size_t reads = register_reads, memory = memory_reads;
    entry_callback(0, entry_site);
    assert(callsite_used == CALLSITE_LIMIT && callsite_after_limit == 1);
    assert(register_reads == reads && memory_reads == memory);
    callsite_entries = UINT64_MAX;
    entry_callback(0, entry_site);
    assert(callsite_overflow && callsite_entries == UINT64_MAX);
    assert(export_phase(true));
    entry_callback(0, entry_site); assert(register_reads == reads);
    assert(ftell(profile.output) < 131072);
    callsite_finish(); teardown();
    assert(!callsite_selected(0, 1));
    assert(!callsite_selected(1, 0));
    for (uint64_t stride = 1; stride <= 1024; stride *= 2) {
        for (uint64_t entry = 1; entry <= 4096; ++entry) {
            assert(callsite_selected(entry, stride) == (entry % stride == 1 % stride));
        }
        assert(callsite_selected(UINT64_MAX, stride) == ((UINT64_MAX - 1) % stride == 0));
    }
    puts("TCG-CALLSITE-TEST-PASS phase=true signature=true bounds=true failed-reads=true overflow=true");
    return 0;
}
