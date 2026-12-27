/* Device timestamps for the offscreen workload. Copy both results and
 * availability words into the existing coherent pixel readback buffer. */
struct draw_clock {
    VkQueryPool pool;
    unsigned bits;
    double period;
    uint64_t mask;
    double total, min, max;
};

enum { CLOCK_BYTES = 4 * sizeof(uint64_t) };

static void start_draw_clock(struct draw_clock *clock, VkPhysicalDevice gpu, uint32_t bits) {
    VkPhysicalDeviceProperties props;
    vkGetPhysicalDeviceProperties(gpu, &props);
    clock->bits = bits;
    clock->period = props.limits.timestampPeriod;
    if (bits < 36 || bits > 64 || !(clock->period > 0 && clock->period <= 1e9)) {
        fprintf(stderr, "Missing or invalid timestamp clock bits=%u period=%g\n",
                bits, clock->period);
        exit(EXIT_FAILURE);
    }
    clock->mask = UINT64_MAX >> (64 - bits);
    VK(vkCreateQueryPool(device, &(VkQueryPoolCreateInfo) {
        .sType = VK_STRUCTURE_TYPE_QUERY_POOL_CREATE_INFO,
        .queryType = VK_QUERY_TYPE_TIMESTAMP, .queryCount = 2,
    }, NULL, &clock->pool));
}

static void write_draw_clock(struct draw_clock *clock, VkCommandBuffer cmd, VkBuffer output) {
    vkCmdWriteTimestamp(cmd, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, clock->pool, 1);
    vkCmdCopyQueryPoolResults(cmd, clock->pool, 0, 2, output, BYTES, 2 * sizeof(uint64_t),
                              VK_QUERY_RESULT_64_BIT | VK_QUERY_RESULT_WITH_AVAILABILITY_BIT |
                              VK_QUERY_RESULT_WAIT_BIT);
    barrier(cmd, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_ACCESS_TRANSFER_WRITE_BIT,
            VK_PIPELINE_STAGE_HOST_BIT, VK_ACCESS_HOST_READ_BIT);
}

static void read_draw_clock(struct draw_clock *clock, const void *pixels, unsigned frame) {
    uint64_t data[4];
    memcpy(data, (const uint8_t *)pixels + BYTES, sizeof(data));
    uint64_t ticks = (data[2] - data[0]) & clock->mask;
    if (!data[1] || !data[3] || !ticks || ticks > (clock->mask >> 1)) {
        fprintf(stderr, "Invalid timestamp pair frame=%u available=%" PRIu64 "/%" PRIu64
                " ticks=%" PRIu64 " bits=%u period-ns=%.9g\n", frame, data[1], data[3],
                ticks, clock->bits, clock->period);
        exit(EXIT_FAILURE);
    }
    if (!frame) return; /* The warmup must also write both timestamps. */
    double ns = (double)ticks * clock->period;
    clock->total += ns;
    if (frame == 1 || clock->min > ns) clock->min = ns;
    if (clock->max < ns) clock->max = ns;
}
