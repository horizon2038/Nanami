/* Host-only, opt-in entry samples. Include after the TCG profile state.
 * Explicit PCs must be verified against the actual guest ELF beforehand.
 * A return PC is a stack observation, not a PID or a guaranteed direct caller. */
#ifndef NANAMI_CALLSITE_PC
#error "provide an explicitly verified NANAMI_CALLSITE_PC"
#endif
#ifndef NANAMI_CALLSITE_PC2
#define NANAMI_CALLSITE_PC2 0
#endif
// Keep the original large-entry capture as the default. Periodic sampling
// can instead span an interaction phase without retaining every call or
// allowing early small calls to consume the entire bounded sample budget.
#ifndef NANAMI_CALLSITE_MIN_BYTES
#define NANAMI_CALLSITE_MIN_BYTES 65536
#endif
#ifndef NANAMI_CALLSITE_SAMPLE_STRIDE
#define NANAMI_CALLSITE_SAMPLE_STRIDE 1
#endif
#if NANAMI_CALLSITE_SAMPLE_STRIDE < 1
#error "NANAMI_CALLSITE_SAMPLE_STRIDE must be positive"
#endif
enum { CALLSITE_LIMIT = 128, CALLSITE_MIN_BYTES = NANAMI_CALLSITE_MIN_BYTES,
       CALLSITE_REGS = 7 };
static const char *const callsite_names[CALLSITE_REGS] = {
    "rdi", "rsi", "rdx", "rsp", "rbp", "cr3", "fs_base",
};
static struct {
    struct qemu_plugin_register *registers[CALLSITE_REGS];
    GByteArray *buffer;
} callsite_cpus[64];
struct callsite_sample {
    unsigned int cpu, valid;
    uint64_t pc, args[CALLSITE_REGS], return_pc;
};
static struct callsite_sample callsite_samples[CALLSITE_LIMIT];
static size_t callsite_used;
static uint64_t callsite_entries, callsite_after_limit, callsite_failures;
static bool callsite_overflow;

static bool callsite_selected(uint64_t entry, uint64_t stride) {
    return entry != 0 && stride != 0 && (entry - 1) % stride == 0;
}

static void callsite_count(uint64_t *count) {
    if (*count == UINT64_MAX) { callsite_overflow = true; }
    else { ++*count; }
}

static void callsite_init(unsigned int cpu, void *unused) {
    (void)unused;
    if (cpu >= 64) { return; }
    if (callsite_cpus[cpu].buffer != NULL) {
        g_byte_array_free(callsite_cpus[cpu].buffer, true);
    }
    memset(&callsite_cpus[cpu], 0, sizeof(callsite_cpus[cpu]));
    GArray *descriptors = qemu_plugin_get_registers();
    if (descriptors == NULL) { return; }
    callsite_cpus[cpu].buffer = g_byte_array_sized_new(8);
    for (guint i = 0; i < descriptors->len; ++i) {
        qemu_plugin_reg_descriptor *descriptor = &g_array_index(descriptors, qemu_plugin_reg_descriptor, i);
        for (size_t reg = 0; reg < CALLSITE_REGS; ++reg) {
            if (strcmp(descriptor->name, callsite_names[reg]) == 0) {
                callsite_cpus[cpu].registers[reg] = descriptor->handle;
            }
        }
    }
    g_array_free(descriptors, true);
}
static bool callsite_value(GByteArray *buffer, uint64_t *value) {
    if (buffer->len != 8) { return false; }
    *value = 0;
    for (unsigned int i = 0; i < 8; ++i) {
        *value |= (uint64_t)buffer->data[i] << (i * 8);
    }
    return true;
}
static bool callsite_read(unsigned int cpu, size_t reg, uint64_t *value) {
    struct qemu_plugin_register *handle = callsite_cpus[cpu].registers[reg];
    GByteArray *buffer = callsite_cpus[cpu].buffer;
    if (handle == NULL || buffer == NULL) { return false; }
    g_byte_array_set_size(buffer, 0);
    return qemu_plugin_read_register(handle, buffer) && callsite_value(buffer, value);
}
static void callsite_enter(unsigned int cpu, void *site) {
    g_mutex_lock(&profile.mutex);
    if (profile.phase != ACTIVE || cpu >= 64) {
        g_mutex_unlock(&profile.mutex); return;
    }
    callsite_count(&callsite_entries);
    if (callsite_used == CALLSITE_LIMIT) {
        callsite_count(&callsite_after_limit);
        g_mutex_unlock(&profile.mutex); return;
    }
    if (!callsite_selected(callsite_entries, NANAMI_CALLSITE_SAMPLE_STRIDE)) {
        g_mutex_unlock(&profile.mutex); return;
    }
    struct callsite_sample sample = {.cpu = cpu, .pc = (uintptr_t)site};
    if (!callsite_read(cpu, 2, &sample.args[2])) {
        callsite_count(&callsite_failures);
        g_mutex_unlock(&profile.mutex); return;
    }
    if (sample.args[2] < CALLSITE_MIN_BYTES) {
        g_mutex_unlock(&profile.mutex); return;
    }
    sample.valid = 1u << 2;
    for (size_t reg = 0; reg < CALLSITE_REGS; ++reg) {
        if (reg != 2 && callsite_read(cpu, reg, &sample.args[reg])) {
            sample.valid |= 1u << reg;
        }
    }
    if ((sample.valid & (1u << 3)) != 0) {
        GByteArray *buffer = callsite_cpus[cpu].buffer;
        g_byte_array_set_size(buffer, 0);
        if (qemu_plugin_read_memory_vaddr(sample.args[3], buffer, 8)
            && callsite_value(buffer, &sample.return_pc)) {
            sample.valid |= 1u << CALLSITE_REGS;
        }
    }
    callsite_samples[callsite_used++] = sample;
    g_mutex_unlock(&profile.mutex);
}
static void callsite_translate(struct qemu_plugin_tb *tb) {
    static const unsigned char entry[] = {0xc5, 0xf9, 0x6e, 0xc6}; /* vmovd esi,xmm0 */
    for (size_t i = 0; i < qemu_plugin_tb_n_insns(tb); ++i) {
        struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
        uint64_t pc = qemu_plugin_insn_vaddr(insn);
        if (pc != NANAMI_CALLSITE_PC && (NANAMI_CALLSITE_PC2 == 0 || pc != NANAMI_CALLSITE_PC2)) { continue; }
        unsigned char bytes[sizeof(entry)];
        if (qemu_plugin_insn_data(insn, bytes, sizeof(bytes)) == sizeof(bytes)
            && memcmp(bytes, entry, sizeof(entry)) == 0) {
            qemu_plugin_register_vcpu_insn_exec_cb(insn, callsite_enter,
                QEMU_PLUGIN_CB_R_REGS, (void *)(uintptr_t)pc);
        }
    }
}
static void callsite_begin(void) {
    callsite_used = 0; callsite_entries = 0; callsite_after_limit = 0; callsite_failures = 0;
    callsite_overflow = false;
}
static void callsite_export(void) {
    fprintf(profile.output, "# callsite-v1 diagnostic-only=1 overflow=%u limit=%u min-bytes=%u stride=%" PRIu64 " samples=%zu entries=%" PRIu64 " after-limit=%" PRIu64 " register-failures=%" PRIu64 "\n",
        callsite_overflow, CALLSITE_LIMIT, CALLSITE_MIN_BYTES,
        (uint64_t)NANAMI_CALLSITE_SAMPLE_STRIDE, callsite_used, callsite_entries,
        callsite_after_limit, callsite_failures);
    for (size_t i = 0; i < callsite_used; ++i) {
        const struct callsite_sample *sample = &callsite_samples[i];
        fprintf(profile.output, "# callsite cpu=%u pc=%" PRIx64 " valid=%x", sample->cpu, sample->pc, sample->valid);
        for (size_t reg = 0; reg < CALLSITE_REGS; ++reg) {
            fprintf(profile.output, " %s=%" PRIx64, callsite_names[reg], sample->args[reg]);
        }
        fprintf(profile.output, " return=%" PRIx64 "\n", sample->return_pc);
    }
}
static void callsite_finish(void) {
    for (size_t cpu = 0; cpu < 64; ++cpu) {
        if (callsite_cpus[cpu].buffer != NULL) {
            g_byte_array_free(callsite_cpus[cpu].buffer, true);
            callsite_cpus[cpu].buffer = NULL;
        }
    }
}
