/* Diagnostic builds only. The launcher retains ownership across child exec.
 * The scope includes every task served by this Alter instance. */
extern int prctl(int, ...);

static int latency_scope_start(void) {
    return prctl(15, "nscope.time", 0UL, 0UL, 0UL) == 0;
}

static unsigned long latency_scope_stop(void) {
    static unsigned long packet[8 + 2 * 513];
    if (prctl(15, "nscope.stop", 0UL, 0UL, 0UL) != 0 ||
        prctl(0x4e530001, packet, sizeof(packet), 0UL, 0UL) != (int)sizeof(packet) ||
        packet[0] != 0x00315043534e414eUL || packet[2] != 1 ||
        packet[3] > packet[4] || packet[5] != 1 || packet[6] != 513 ||
        packet[7] != 2) return 0;
    return packet[1];
}
