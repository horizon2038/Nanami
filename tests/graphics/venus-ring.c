// Exercise the service's dispatch loop with deterministic producer races.
// The decoder below publishes a burst while the first command is executing.
#include <assert.h>
#include <stdbool.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>

enum {
    VK_RING_STATUS_IDLE_BIT_MESA = 1, VK_RING_STATUS_FATAL_BIT_MESA = 2,
    VK_RING_STATUS_ALIVE_BIT_MESA = 4, SENTINEL = 8,
};

struct vkr_ring {
    struct { uint32_t cur, size; } buffer;
    struct { atomic_uint *tail; } control;
    struct { bool *data; } dispatch;
    bool started, monitor;
    uint8_t cmd[64];
    atomic_uint status;
    unsigned dispatches, kicks, fail_at;
    uint32_t publish[2];
};

static uint32_t vkr_ring_load_tail(const struct vkr_ring *r)
{
    return atomic_load_explicit(r->control.tail, memory_order_acquire);
}

static void vkr_ring_set_status_bits(struct vkr_ring *r, uint32_t bits)
{
    atomic_fetch_or(&r->status, bits);
}

static inline void vkr_ring_unset_status_bits(struct vkr_ring *r, uint32_t bits)
{
    atomic_fetch_and(&r->status, ~bits);
}

static void vkr_context_set_fatal(bool *fatal)
{
    *fatal = true;
}

static void vkr_ring_read_buffer(struct vkr_ring *r, void *dst, uint32_t n)
{
    assert(dst == r->cmd && n && n <= sizeof(r->cmd) && n % 4 == 0);
    r->buffer.cur += n;
}

static bool vkr_ring_submit_cmd(struct vkr_ring *r, const uint8_t *src,
                                uint32_t size, uint32_t head)
{
    assert(src == r->cmd && head + size == r->buffer.cur);
    unsigned i = r->dispatches++;
    if (i < 2 && r->publish[i]) {
        // Same tail publication and status check as the producer.
        atomic_store(r->control.tail, r->buffer.cur + r->publish[i]);
        if (atomic_load(&r->status) & VK_RING_STATUS_IDLE_BIT_MESA)
            ++r->kicks;
    }
    return r->dispatches != r->fail_at;
}

#include "../../nanami/servers/core-services/intel-graphics-server/venus/ring.inc"

int main(void)
{
    atomic_uint tail = 0;
    bool fatal = false;
    struct vkr_ring r = {
        .buffer = { UINT32_MAX - 3, 64 }, .control.tail = &tail,
        .dispatch.data = &fatal, .monitor = true, .status = SENTINEL, .publish = { 64, 8 },
    };
    vkr_ring_start(&r);
    atomic_fetch_and(&r.status, ~VK_RING_STATUS_ALIVE_BIT_MESA);
    vkr_ring_notify(&r);
    assert(r.dispatches == 2 && r.buffer.cur == 64 && !fatal);
    assert(r.kicks == 1 && atomic_load(&tail) == 72);
    assert(atomic_load(&r.status) == (SENTINEL | VK_RING_STATUS_IDLE_BIT_MESA | VK_RING_STATUS_ALIVE_BIT_MESA));
    vkr_ring_notify(&r);
    assert(r.dispatches == 3 && r.buffer.cur == 72 && !fatal);
    vkr_ring_notify(&r);
    assert(r.dispatches == 3 && atomic_load(&r.status) & VK_RING_STATUS_IDLE_BIT_MESA);
    assert(vkr_ring_stop(&r));
    vkr_ring_notify(&r);
    assert(fatal && atomic_load(&r.status) & VK_RING_STATUS_FATAL_BIT_MESA);

    for (unsigned i = 0; i < 4; ++i) {
        fatal = false;
        atomic_store(&tail, 4);
        struct vkr_ring bad = {
            .buffer.size = 64, .control.tail = &tail, .dispatch.data = &fatal,
            .fail_at = i < 2 ? i + 1 : 0, .publish = { i == 2 ? 3 : i == 3 ? 68 : 4 },
        };
        vkr_ring_start(&bad);
        vkr_ring_notify(&bad);
        assert(fatal && atomic_load(&bad.status) & VK_RING_STATUS_FATAL_BIT_MESA);
        assert(bad.dispatches == (i == 1 ? 2u : 1u));
    }
    puts("PASS bounded Venus ring wake and racing tail");
}
