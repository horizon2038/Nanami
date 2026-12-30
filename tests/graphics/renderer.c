// End-to-end transport check with the same freestanding Venus client,
// command decoder, shaders and pixel checks as the Nanami binaries.
#include "nanami_renderer.h"
#include "native-present.h"
#include <assert.h>
#include <inttypes.h>
#include <stdatomic.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

enum { PAGE = 4096, RING = 2048, DATA = 192, RESOURCE = 41 };
struct connection {
    struct vkr_context *ctx;
    uint32_t caps[64];
    _Alignas(PAGE) uint32_t stream[2 * PAGE / 4];
    void *map;
    size_t bytes;
    unsigned attached, released, controls, presented, kicks;
    uint64_t readback_ns;
    uint32_t tail;
    uint64_t blob;
    enum { CONNECTED, LOSE_RING_REPLY, DISCONNECTED } state;
};
int nn_venus_probe(struct connection *, uint32_t, struct nn_report *);
static uint64_t retired;

static void retire(uint32_t id, uint32_t ring, uint64_t fence)
{
    assert(id == 1 && !ring);
    retired = fence;
}

uint64_t nn_venus_clock_ns(struct connection *c)
{
    struct timespec ts;
    assert(c && clock_gettime(CLOCK_MONOTONIC, &ts) == 0);
    return ts.tv_sec * UINT64_C(1000000000) + ts.tv_nsec;
}

int nn_venus_control(struct connection *c, const uint32_t *words, size_t bytes)
{
    if (c->state == DISCONNECTED)
        return -1;
    c->controls++;
    return nn_vkr_submit(c->ctx, words, bytes) && c->state != LOSE_RING_REPLY ? 0 : -1;
}

static void released(void *cookie, void *ptr, size_t bytes)
{
    struct connection *c = cookie;
    assert(c->map == ptr && c->bytes == bytes);
    c->released++;
    c->map = NULL;
    c->bytes = 0;
}

int nn_venus_map(struct connection *c, uint64_t blob, size_t bytes)
{
    assert(!c->map && bytes >= FRAME_BYTES);
    assert(!nn_vkr_map(c->ctx, blob, SIZE_MAX, released, c));
    c->map = nn_vkr_map(c->ctx, blob, bytes, released, c);
    if (!c->map)
        return -1;
    c->bytes = bytes;
    c->blob = blob;
    c->attached++;
    assert(!nn_vkr_map(c->ctx, blob, bytes, released, c));
    return 0;
}

volatile uint32_t *nn_venus_page(struct connection *c, size_t index)
{
    if (!c->map || index >= c->bytes / PAGE)
        return NULL;
    return (uint32_t *)c->map + index * (PAGE / 4);
}

size_t nn_venus_ring_bytes(void) { return RING; }

int nn_venus_protocol_extension(struct connection *c, uint32_t n)
{
    return n && n < 1024 && (c->caps[5 + n / 32] & (1u << (n % 32))) != 0;
}

int nn_venus_indirect(struct connection *c, const uint32_t *data, size_t bytes,
                      size_t reply, size_t *offset)
{
    if (bytes > PAGE || reply > PAGE - bytes || c->stream[0] != c->tail || bytes % 4)
        return -1;
    *offset = PAGE - bytes;
    memcpy((uint8_t *)c->stream + PAGE + *offset, data, bytes);
    return 0;
}

int nn_venus_publish(struct connection *c, const uint32_t *data, size_t bytes, uint32_t *seq)
{
    if (c->state == DISCONNECTED)
        return -1;
    if (bytes > RING || bytes % 4 || c->stream[0] != c->tail || !(c->stream[128/4] & 1))
        return -1;
    size_t pos = c->tail % RING;
    size_t first = bytes < RING - pos ? bytes : RING - pos;
    uint8_t *dst = (uint8_t *)c->stream + DATA;
    memcpy(dst + pos, data, first);
    memcpy(dst, (const uint8_t *)data + first, bytes - first);
    c->tail += bytes;
    *seq = c->tail;
    __atomic_store_n(&c->stream[64/4], c->tail, __ATOMIC_RELEASE);
    // Alternate notification and synchronous wait paths, including wrap.
    return c->kicks++ & 1;
}

int nn_venus_read(struct connection *c, uint32_t seq, uint32_t *dst, size_t bytes)
{
    if (seq != c->tail || __atomic_load_n(c->stream, __ATOMIC_ACQUIRE) != seq || bytes > PAGE)
        return -1;
    memcpy(dst, c->stream + PAGE/4, bytes);
    return 0;
}

int nn_venus_window(struct connection *c, size_t w, size_t h)
{
    return c->map && w == SIDE && h == SIDE ? 0 : -1;
}

static void queue_fences(struct connection *c)
{
    // Run while the real device and its timeline 1 are live. A peek
    // must not recycle bits or deliver an out-of-band stack cookie.
    for (unsigned pass = 0; pass < 2; ++pass) {
        uint32_t pending = 0;
        for (unsigned i = 0; i < 32; ++i) {
            uint32_t bit = nn_vkr_defer(c->ctx, 1);
            assert(bit && !(bit & (bit - 1)) && !(pending & bit));
            pending |= bit;
        }
        assert(pending == UINT32_MAX && !nn_vkr_defer(c->ctx, 1));
        uint64_t start = nn_venus_clock_ns(c);
        while (nn_vkr_poll(c->ctx, false, false) != pending) {
            assert(nn_venus_clock_ns(c) - start < UINT64_C(3000000000));
            nanosleep(&(struct timespec){ .tv_nsec = 1000000 }, NULL);
        }
        assert(!nn_vkr_defer(c->ctx, 1));
        assert(nn_vkr_poll(c->ctx, true, false) == pending);
        assert(!nn_vkr_poll(c->ctx, true, false) && retired == 9);
    }
    fprintf(stderr, "PASS 64 Vulkan queue fences\n");
}

int nn_venus_present(struct connection *c, size_t w, size_t h)
{
    if (nn_venus_window(c, w, h))
        return -1;
    uint64_t begin = nn_venus_clock_ns(c);
    const uint32_t *pixels = c->map;
    if (pixels[0] == 0xff0000ffu) {
        for (size_t i = 0; i < w*h; ++i)
            if (pixels[i] != 0xff0000ffu)
                return -1;
    } else {
        for (size_t i = 0; i < w*h; ++i) {
            size_t sum = i % w + i / w + 1;
            if (sum != w && pixels[i] != (sum < w ? 0xff00ff00u : 0xffff0000u))
                return -1;
        }
    }
    c->readback_ns += nn_venus_clock_ns(c) - begin;
    if (!c->presented)
        queue_fences(c);
    c->presented++;
    return 0;
}

// Lose the producer after the staging allocation has been bound and mapped.
// Drop the client's cleanup commands so only the renderer can revoke it.
static int disconnect_mapped(const struct nn_venus_device *device, void *data)
{
    struct connection *c = data;
    assert(c->map && c->bytes >= device->capacity && c->blob);
    assert(c->attached == 1 && !c->released);
    c->state = DISCONNECTED;
    return -1;
}

static void check_mapped_disconnect(const uint32_t *caps, size_t bytes, bool detach)
{
    struct connection c = { .ctx = nn_vkr_create(1, retire) };
    memcpy(c.caps, caps, sizeof(c.caps));
    assert(c.ctx && nn_vkr_attach(c.ctx, RESOURCE, c.stream, sizeof(c.stream)));
    assert(nn_venus_run(&c, RESOURCE, bytes, disconnect_mapped, &c) != 0);
    assert(c.state == DISCONNECTED && c.map && !c.released);
    if (detach) {
        // A live ring loses its command resource first. Its fatal state
        // must still allow an explicit unmap of the other resource.
        assert(nn_vkr_detach(c.ctx, RESOURCE));
        assert(nn_vkr_unmap(c.ctx, c.blob));
        assert(!c.map && c.released == 1);
        assert(!nn_vkr_unmap(c.ctx, c.blob));
    }
    nn_vkr_destroy(c.ctx);
    assert(!c.map && c.released == 1);
}

#ifdef NANAMI_NO_GPU_WRITES
__attribute__((visibility("default")))
int nn_renderer_negative(void *opaque)
{
    uint32_t pci = *(const uint32_t *)opaque;
#else
int main(int argc, char **argv)
{
    if (argc != 2 || (strcmp(argv[1], "intel") && strcmp(argv[1], "lvp")))
        return 2;
#endif
    struct connection c = {0};
    struct nn_report report = {0};
    size_t bytes = nn_vkr_caps(c.caps, sizeof(c.caps));
    assert(bytes >= 37*4 && bytes <= sizeof(c.caps) && (c.caps[5] & 1));
    // Lose the client after CREATE_RING. Destroying the live ring's
    // resource must prevent further submissions and allow all UNREFs.
    struct connection lost = { .ctx = nn_vkr_create(1, retire), .state = LOSE_RING_REPLY };
    memcpy(lost.caps, c.caps, sizeof(c.caps));
    assert(lost.ctx && nn_vkr_attach(lost.ctx, RESOURCE, lost.stream, sizeof(lost.stream)));
    assert(nn_vkr_attach(lost.ctx, RESOURCE + 1, c.stream, sizeof(c.stream)));
    assert(nn_venus_probe(&lost, RESOURCE, &report) != 0 && lost.controls == 1);
    assert(lost.stream[128/4] & 1);
    assert(nn_vkr_detach(lost.ctx, RESOURCE));
    assert(!nn_vkr_detach(lost.ctx, RESOURCE));
    assert(!nn_vkr_fence(lost.ctx, 0, 9));
    assert(!nn_vkr_attach(lost.ctx, RESOURCE, lost.stream, sizeof(lost.stream)));
    assert(nn_vkr_detach(lost.ctx, RESOURCE + 1));
    nn_vkr_destroy(lost.ctx);

    // Reuse the context and stream IDs across both teardown orders and
    // the reported browser allocation sizes before the normal pixel test.
    for (unsigned i = 0; i < 2; ++i) {
        check_mapped_disconnect(c.caps, 42840132, i != 0);
        check_mapped_disconnect(c.caps, 1920000, i == 0);
    }
    memset(&report, 0, sizeof(report));
    assert(!nn_vkr_create(0, retire) && !nn_vkr_create(1, NULL));
    c.ctx = nn_vkr_create(1, retire);
    assert(c.ctx && nn_vkr_fence(c.ctx, 0, 9) && retired == 9);
    assert(!nn_vkr_defer(c.ctx, 0) && !nn_vkr_defer(c.ctx, 1) && !nn_vkr_defer(c.ctx, 64));
    assert(!nn_vkr_poll(c.ctx, true, false));
    assert(!nn_vkr_fence(c.ctx, 64, 10) && retired == 9);
    assert(!nn_vkr_submit(c.ctx, c.stream, 3));
    assert(!nn_vkr_detach(c.ctx, RESOURCE));
    assert(!nn_vkr_attach(c.ctx, 0, c.stream, sizeof(c.stream)));
    assert(nn_vkr_attach(c.ctx, RESOURCE, c.stream, sizeof(c.stream)));
    assert(!nn_vkr_attach(c.ctx, RESOURCE, c.stream, sizeof(c.stream)));
    uint64_t begin = nn_venus_clock_ns(&c);
    int r = nn_venus_probe(&c, RESOURCE, &report);
    uint64_t elapsed = nn_venus_clock_ns(&c) - begin;
    fprintf(stderr, "stage=%d gpu=%.256s vendor=%x device=%x driver=%u controls=%u kicks=%u "
            "frames=%u pixels=%u presents=%u release=%u/%u render_ns=%" PRIu64
            " readback_ns=%" PRIu64 " probe_ns=%" PRIu64 "\n",
            r, report.name, report.vendor, report.device, report.info.driver_id, c.controls,
            c.kicks, report.frames, report.checked, c.presented, c.released, c.attached,
            report.render_ns, c.readback_ns, elapsed);
    if (!r)
        assert(nn_vkr_detach(c.ctx, RESOURCE));
    nn_vkr_destroy(c.ctx);
    assert(!c.map && c.attached == c.released);
#ifdef NANAMI_NO_GPU_WRITES
    assert(c.attached == 1 && !c.presented && !report.verified);
    assert(report.vendor == 0x8086 && report.device == pci && report.type == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU);
    return r; // the fill must fail its first byte comparison
#else
    if (r)
        return 1;
    assert(c.attached && c.presented == 4 && report.frames == FRAME_COUNT);
    assert(report.checked == FRAME_COUNT * (SIDE * SIDE - SIDE));
    if (!strcmp(argv[1], "intel"))
        assert(report.vendor == 0x8086 && report.info.driver_id == VK_DRIVER_ID_INTEL_OPEN_SOURCE_MESA &&
               report.type != VK_PHYSICAL_DEVICE_TYPE_CPU);
    else
        assert(report.type == VK_PHYSICAL_DEVICE_TYPE_CPU && report.info.driver_id == VK_DRIVER_ID_MESA_LLVMPIPE);
    return 0;
#endif
}
