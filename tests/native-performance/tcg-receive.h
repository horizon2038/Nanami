/* Optional host-only filter for diagnostic Alter receive-marker cookies.
 * All vCPU TB entries between markers are counted, not just Alter's CPU.
 * Marker-containing TBs have entry-boundary bias. Never call weights CPU time. */
static struct {
    atomic_bool receiving, invalid;
    atomic_uint_fast64_t begins, ends;
    uint64_t baseline_begins, baseline_ends;
} receive_filter;

static void receive_marker(unsigned int cpu, void *data) {
    (void)cpu;
    bool begin = (uintptr_t)data != 0;
    bool previous = atomic_exchange(&receive_filter.receiving, begin);
    if (previous == begin) {
        atomic_store(&receive_filter.invalid, true);
    }
    if (begin) {
        atomic_fetch_add(&receive_filter.begins, 1);
    } else {
        atomic_fetch_add(&receive_filter.ends, 1);
    }
}

static void receive_count(unsigned int cpu, void *data) {
    if (!atomic_load(&receive_filter.receiving)) {
        return;
    }
    const struct block *block = data;
    qemu_plugin_u64_add(counter(0), cpu, 1);
    qemu_plugin_u64_add(counter(1), cpu, block->key.instructions);
    qemu_plugin_u64_add(counter(block->slot), cpu, 1);
}

static void receive_translate(struct qemu_plugin_tb *tb) {
    for (size_t i = 0; i < qemu_plugin_tb_n_insns(tb); ++i) {
        struct qemu_plugin_insn *insn = qemu_plugin_tb_get_insn(tb, i);
        unsigned char data[16];
        size_t bytes = qemu_plugin_insn_data(insn, data, sizeof(data));
        if (bytes != 10 || data[0] != 0x49 || data[1] != 0xbb) {
            continue;
        }
        bool begin = memcmp(data + 2, "NRXBEGIN", 8) == 0;
        bool end = memcmp(data + 2, "NRXEND!!", 8) == 0;
        if (begin || end) {
            qemu_plugin_register_vcpu_insn_exec_cb(insn, receive_marker,
                QEMU_PLUGIN_CB_NO_REGS, (void *)(uintptr_t)begin);
        }
    }
}

static void receive_begin(void) {
    receive_filter.baseline_begins = atomic_load(&receive_filter.begins);
    receive_filter.baseline_ends = atomic_load(&receive_filter.ends);
    if (atomic_load(&receive_filter.receiving) || atomic_load(&receive_filter.invalid)) {
        profile.invalid = true;
    }
}

static void receive_validate(void) {
    uint64_t begins = atomic_load(&receive_filter.begins);
    uint64_t ends = atomic_load(&receive_filter.ends);
    if (begins < receive_filter.baseline_begins || ends < receive_filter.baseline_ends) {
        profile.invalid = true;
    }
    begins -= receive_filter.baseline_begins;
    ends -= receive_filter.baseline_ends;
    if (begins == 0 || begins != ends || atomic_load(&receive_filter.receiving)
        || atomic_load(&receive_filter.invalid)) {
        profile.invalid = true;
    }
}

static void receive_report(void) {
    fprintf(profile.output, "# receive-only=1 marker-begins=%" PRIu64 " marker-ends=%" PRIu64 " marker-invalid=%u\n",
        atomic_load(&receive_filter.begins) - receive_filter.baseline_begins,
        atomic_load(&receive_filter.ends) - receive_filter.baseline_ends,
        atomic_load(&receive_filter.invalid));
}
