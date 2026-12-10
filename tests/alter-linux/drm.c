/* Freestanding Linux LP64 KMS client, run inside a graphics-enabled negoto root. */
typedef unsigned long word;
typedef unsigned int u32;
typedef unsigned long long u64;
static long call6(long n, long a, long b, long c, long d, long e, long f) {
    register long r10 __asm__("r10") = d;
    register long r8 __asm__("r8") = e;
    register long r9 __asm__("r9") = f;
    long result;
    __asm__ volatile("syscall" : "=a"(result) : "a"(n), "D"(a), "S"(b), "d"(c), "r"(r10), "r"(r8), "r"(r9) : "rcx", "r11", "memory");
    return result;
}
#define CHECK(condition) do { if (!(condition)) { return __LINE__; } } while (0)
#define IOCTL(n, type) (0xc0006400UL | (sizeof(type) << 16) | (n))
static long control(long fd, word request, void *data) { return call6(16, fd, request, (long)data, 0, 0, 0); }
struct mode {
    u32 clock;
    unsigned short hdisplay, hsync_start, hsync_end, htotal, hskew;
    unsigned short vdisplay, vsync_start, vsync_end, vtotal, vscan;
    u32 vrefresh, flags, type;
    char name[32];
};
struct resources { u64 fbs, crtcs, connectors, encoders; u32 count_fbs, count_crtcs, count_connectors, count_encoders, min_width, max_width, min_height, max_height; };
struct connector { u64 encoders, modes, props, prop_values; u32 count_modes, count_props, count_encoders, encoder, id, type, type_id, connection, width_mm, height_mm, subpixel, pad; };
struct dumb { u32 height, width, bpp, flags, handle, pitch; u64 size; };
struct map { u32 handle, pad; u64 offset; };
struct framebuffer { u32 id, width, height, pitch, bpp, depth, handle; };
struct crtc { u64 connectors; u32 count_connectors, id, framebuffer, x, y, gamma_size, valid; struct mode mode; };
struct flip { u32 crtc, framebuffer, flags, reserved; u64 user; };
struct event { u32 type, length; u64 user; u32 seconds, micros, sequence, crtc; };
struct clip { unsigned short x1, y1, x2, y2; };
struct dirty { u32 framebuffer, flags, color, count; u64 clips; };
_Static_assert(sizeof(struct mode) == 68, "mode ABI");
_Static_assert(sizeof(struct connector) == 80, "connector ABI");
_Static_assert(sizeof(struct crtc) == 104, "CRTC ABI");
long test_main(void) {
    long fd = call6(2, (long)"/dev/dri/card0", 2, 0, 0, 0, 0);
    CHECK(fd >= 0);
    u64 cap[2] = {1, 0};
    CHECK(control(fd, IOCTL(0x0c, cap), cap) == 0 && cap[1] == 1);
    struct resources resources = {0};
    CHECK(control(fd, IOCTL(0xa0, resources), &resources) == 0);
    CHECK(resources.count_crtcs == 1 && resources.count_connectors == 1);
    u32 connector_id = 0, crtc_id = 0;
    resources.crtcs = (word)&crtc_id; resources.connectors = (word)&connector_id;
    resources.count_encoders = 0;
    CHECK(control(fd, IOCTL(0xa0, resources), &resources) == 0);
    struct mode mode = {0};
    struct connector connector = { .modes = (word)&mode, .count_modes = 1, .id = connector_id };
    CHECK(control(fd, IOCTL(0xa7, connector), &connector) == 0 && connector.connection == 1);
    struct dumb dumb = { .width = mode.hdisplay, .height = mode.vdisplay, .bpp = 32 };
    CHECK(control(fd, IOCTL(0xb2, dumb), &dumb) == 0);
    struct map map = { .handle = dumb.handle };
    CHECK(control(fd, IOCTL(0xb3, map), &map) == 0 && map.offset != 0);
    long address = call6(9, 0, dumb.size, 3, 1, fd, map.offset);
    CHECK(address > 0);
    for (u32 row = 0; row < dumb.height; ++row) {
        u32 *pixels = (u32 *)(address + row * dumb.pitch);
        for (u32 col = 0; col < dumb.width; ++col) { pixels[col] = 0x00112233; }
    }
    struct framebuffer framebuffer = { .width = dumb.width, .height = dumb.height, .pitch = dumb.pitch, .bpp = 32, .depth = 24, .handle = dumb.handle };
    CHECK(control(fd, IOCTL(0xae, framebuffer), &framebuffer) == 0);
    struct crtc crtc = { .connectors = (word)&connector_id, .count_connectors = 1, .id = crtc_id, .framebuffer = framebuffer.id, .valid = 1, .mode = mode };
    CHECK(control(fd, IOCTL(0xa2, crtc), &crtc) == 0);
    struct flip flip = { .crtc = crtc_id, .framebuffer = framebuffer.id, .flags = 1, .user = 0x123456789abcdef0ULL };
    CHECK(control(fd, IOCTL(0xb0, flip), &flip) == 0);
    struct { int fd; short events, revents; } poll = { .fd = (int)fd, .events = 1 };
    CHECK(call6(7, (long)&poll, 1, 1000, 0, 0, 0) == 1 && (poll.revents & 1));
    struct event event = {0};
    CHECK(call6(0, fd, (long)&event, sizeof(event), 0, 0, 0) == sizeof(event));
    CHECK(event.type == 2 && event.user == flip.user && event.crtc == crtc_id);
    // More rectangles than the shared damage ring can hold. The last update
    // must survive overflow RPCs and compositor notifications.
    // Its distinct color also permits independent native-display observation.
    u32 side = dumb.width < dumb.height ? dumb.width : dumb.height;
    if (side > 128) { side = 128; }
    for (u32 row = 0; row < side; ++row) {
        u32 *pixels = (u32 *)(address + row * dumb.pitch);
        for (u32 col = 0; col < side; ++col) { pixels[col] = 0x001256a1; }
    }
    struct clip clips[256];
    for (u32 index = 0; index < 255; ++index) {
        unsigned short x = (unsigned short)(index % dumb.width);
        unsigned short y = (unsigned short)(dumb.height - 1);
        clips[index] = (struct clip){x, y, (unsigned short)(x + 1), (unsigned short)(y + 1)};
    }
    clips[255] = (struct clip){0, 0, (unsigned short)side, (unsigned short)side};
    struct dirty dirty = { .framebuffer = framebuffer.id, .count = 256, .clips = (word)clips };
    CHECK(control(fd, IOCTL(0xb1, dirty), &dirty) == 0);
    CHECK(call6(11, address, dumb.size, 0, 0, 0, 0) == 0);
    CHECK(control(fd, IOCTL(0xaf, framebuffer.id), &framebuffer.id) == 0);
    CHECK(control(fd, IOCTL(0xb4, dumb.handle), &dumb.handle) == 0);
    CHECK(call6(3, fd, 0, 0, 0, 0, 0) == 0);
    return 0;
}
