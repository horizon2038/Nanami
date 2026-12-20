/* QEMU system-mode TCG plugin for the VM_TRACE variant of vm-lifecycle.c.
 * Read the symbol addresses from the exact kernel ELF used for this boot.
 * Counts include background work. Report each vCPU separately. */
#include <qemu-plugin.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

QEMU_PLUGIN_EXPORT int qemu_plugin_version = QEMU_PLUGIN_VERSION;
enum { PF, KERNEL, IPC, FAULT_IPC, SPACE, EVENTS, CPUS = 4 };
static uint64_t target[EVENTS], prior[CPUS][EVENTS];
static _Atomic uint64_t counters[CPUS][EVENTS];
static unsigned stage;  /* Written only by the pinned task's vCPU. */

static void count(unsigned cpu, void *which) {
    if (cpu < CPUS)
        atomic_fetch_add_explicit(&counters[cpu][(uintptr_t)which], 1, memory_order_relaxed);
}

static void marker(unsigned cpu, void *which) {
    unsigned tag = (uintptr_t)which;
    if (cpu != 0 || (!!stage) == (!!tag)) {
        fprintf(stderr, "METER-ERROR misplaced or unmatched marker cpu=%u tag=%u\n", cpu, tag);
        return;
    }
    uint64_t delta[CPUS][EVENTS];
    for (unsigned j = 0; j < CPUS; j++) {
        for (unsigned i = 0; i < EVENTS; i++) {
            uint64_t now = atomic_load_explicit(&counters[j][i], memory_order_relaxed);
            delta[j][i] = now - prior[j][i];
            prior[j][i] = now;
        }
    }
    if (!tag) {
        fprintf(stderr, "METER %u", stage);
        for (unsigned j = 0; j < CPUS; j++)
            for (unsigned i = 0; i < EVENTS; i++) fprintf(stderr, " %" PRIu64, delta[j][i]);
        fputc('\n', stderr);
    }
    stage = tag;
}

static void instrument(qemu_plugin_id_t id, struct qemu_plugin_tb *tb) {
    (void)id;
    for (size_t k = 0; k < qemu_plugin_tb_n_insns(tb); k++) {
        struct qemu_plugin_insn *ins = qemu_plugin_tb_get_insn(tb, k);
        uint64_t addr = qemu_plugin_insn_vaddr(ins);
        if (addr >> 63) {
            for (unsigned i = 0; i < EVENTS; i++) {
                if (addr == target[i])
                    qemu_plugin_register_vcpu_insn_exec_cb(ins, count, QEMU_PLUGIN_CB_NO_REGS,
                                                          (void *)(uintptr_t)i);
            }
        } else if (qemu_plugin_insn_size(ins) == 8) {
            uint8_t bytes[8];
            if (qemu_plugin_insn_data(ins, bytes, 8) == 8 &&
                !memcmp(bytes, "\x0f\x1f\x84\x00\x4e\x56\x4d", 7) && bytes[7] <= 5) {
                qemu_plugin_register_vcpu_insn_exec_cb(ins, marker, QEMU_PLUGIN_CB_NO_REGS,
                                                      (void *)(uintptr_t)bytes[7]);
            }
        }
    }
}

QEMU_PLUGIN_EXPORT int qemu_plugin_install(qemu_plugin_id_t id, const qemu_info_t *info,
                                          int argc, char **argv) {
    const char *keys[EVENTS] = {"pf=", "kernel=", "ipc=", "fault=", "space="};
    if (argc != EVENTS || !info->system_emulation || strcmp(info->target_name, "x86_64") ||
        info->system.smp_vcpus != CPUS) return -1;
    for (unsigned i = 0; i < EVENTS; i++) {
        size_t n = strlen(keys[i]);
        if (strncmp(argv[i], keys[i], n)) return -1;
        char *end;
        target[i] = strtoull(argv[i] + n, &end, 16);
        if (*end || !(target[i] >> 63)) return -1;
    }
    qemu_plugin_register_vcpu_tb_trans_cb(id, instrument);
    return 0;
}
