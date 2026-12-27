/* Exercise actual libdrm discovery and request marshaling. */
#define _GNU_SOURCE
#include <errno.h>
#ifdef __linux__
#include <fcntl.h>
#include <linux/sync_file.h>
#include <sys/ioctl.h>
#endif
#include <poll.h>
#include <inttypes.h>
#include <time.h>
#include <unistd.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <xf86drm.h>
#include <xf86drmMode.h>

#define CHECK(ok) do { if (!(ok)) { \
    fprintf(stderr, "Atomic KMS error at line %d: %s (errno %d)\n", __LINE__, #ok, errno); \
    exit(EXIT_FAILURE); } } while (0)

static void add(int fd, drmModeAtomicReq *req, uint32_t obj, uint32_t type,
                const char *name, uint64_t value) {
    drmModeObjectProperties *props = drmModeObjectGetProperties(fd, obj, type);
    CHECK(props);
    uint32_t id = 0;
    for (uint32_t i = 0; i < props->count_props; ++i) {
        drmModePropertyRes *p = drmModeGetProperty(fd, props->props[i]);
        CHECK(p);
        if (!strcmp(p->name, name)) id = p->prop_id;
        drmModeFreeProperty(p);
        if (id) break;
    }
    drmModeFreeObjectProperties(props);
    CHECK(id && drmModeAtomicAddProperty(req, obj, id, value) >= 0);
}

void present_atomic(int fd, uint32_t connector, uint32_t crtc, uint32_t fb,
                    const struct drm_mode_modeinfo *mode) {
    CHECK(!drmSetClientCap(fd, DRM_CLIENT_CAP_ATOMIC, 1));
    drmModePlaneRes *res = drmModeGetPlaneResources(fd);
    CHECK(res && res->count_planes == 1);
    uint32_t plane = res->planes[0];
    drmModeFreePlaneResources(res);
    drmModePlane *p = drmModeGetPlane(fd, plane);
    CHECK(p && p->possible_crtcs == 1 && !p->fb_id && p->count_formats == 1);
    drmModeFreePlane(p);
    uint32_t blob;
    CHECK(!drmModeCreatePropertyBlob(fd, mode, sizeof(*mode), &blob));
    drmModeAtomicReq *req = drmModeAtomicAlloc();
    CHECK(req);
    add(fd, req, connector, DRM_MODE_OBJECT_CONNECTOR, "CRTC_ID", crtc);
    add(fd, req, crtc, DRM_MODE_OBJECT_CRTC, "ACTIVE", 1);
    add(fd, req, crtc, DRM_MODE_OBJECT_CRTC, "MODE_ID", blob);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "CRTC_ID", crtc);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "FB_ID", fb);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "SRC_X", 0);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "SRC_Y", 0);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "SRC_W", (uint64_t)mode->hdisplay << 16);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "SRC_H", (uint64_t)mode->vdisplay << 16);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "CRTC_X", 0);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "CRTC_Y", 0);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "CRTC_W", mode->hdisplay);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "CRTC_H", mode->vdisplay);

    CHECK(drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_TEST_ONLY, NULL) < 0 && errno == EINVAL);
    CHECK(!drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_TEST_ONLY | DRM_MODE_ATOMIC_ALLOW_MODESET, NULL));
    p = drmModeGetPlane(fd, plane);
    CHECK(p && !p->fb_id && !p->crtc_id);
    drmModeFreePlane(p);
    struct pollfd wait = {.fd = fd, .events = POLLIN};
    CHECK(!poll(&wait, 1, 0));
    CHECK(!drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_ALLOW_MODESET | DRM_MODE_PAGE_FLIP_EVENT,
                               (void *)(uintptr_t)fb));
    drmModeAtomicFree(req);
    CHECK(!drmModeDestroyPropertyBlob(fd, blob));
    drmModePropertyBlobRes *retained = drmModeGetPropertyBlob(fd, blob);
    CHECK(retained && retained->length == sizeof(*mode) && !memcmp(retained->data, mode, sizeof(*mode)));
    drmModeFreePropertyBlob(retained);
    p = drmModeGetPlane(fd, plane);
    CHECK(p && p->fb_id == fb && p->crtc_id == crtc);
    drmModeFreePlane(p);
    puts("PASS libdrm atomic modeset and mode lifetime");
}

#ifdef __linux__
static drmModeAtomicReq *damage_request(int fd, uint32_t fb, uint32_t blob) {
    drmModePlaneRes *res = drmModeGetPlaneResources(fd);
    CHECK(res && res->count_planes == 1);
    uint32_t plane = res->planes[0];
    drmModeFreePlaneResources(res);
    drmModeAtomicReq *req = drmModeAtomicAlloc();
    CHECK(req);
    add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "FB_ID", fb);
    if (blob) add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "FB_DAMAGE_CLIPS", blob);
    return req;
}

static uint64_t now_ns(void) {
    struct timespec t;
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &t));
    return (uint64_t)t.tv_sec * UINT64_C(1000000000) + t.tv_nsec;
}

static void paint_clips(uint8_t *pixels, uint32_t pitch,
                        const struct drm_mode_rect clips[2], int on) {
    for (unsigned k = 0; k < 2; ++k) {
        const struct drm_mode_rect *rect = &clips[k];
        for (int32_t y = rect->y1; y < rect->y2; ++y)
            memset(pixels + (size_t)y * pitch + rect->x1 * 4, on ? 0x55 : 0, 32 * 4);
    }
}

static void check_fenced_flip(int fd, uint32_t crtc, uint32_t fb);

void bench_damage(int fd, uint32_t crtc, uint32_t fb, uint8_t *pixels, uint32_t pitch,
                  const struct drm_mode_modeinfo *mode) {
    int32_t w = mode->hdisplay, h = mode->vdisplay;
    CHECK(w >= 64 && h >= 64);
    struct drm_mode_rect clips[] = {{0, 0, 32, 32}, {w-32, h-32, w, h}};
    uint32_t blob;
    CHECK(!drmModeCreatePropertyBlob(fd, clips, sizeof(clips), &blob));
    drmModeAtomicReq *req[] = {damage_request(fd, fb, 0), damage_request(fd, fb, blob)};
    CHECK(!drmModeAtomicCommit(fd, req[1], DRM_MODE_ATOMIC_TEST_ONLY, NULL));
    enum { PAIRS = 32 };
    uint64_t total[2] = {0};
    for (unsigned i = 0; i < PAIRS; ++i) {
        for (unsigned j = 0; j < 2; ++j) {
            unsigned policy = (i ^ j) & 1;
            paint_clips(pixels, pitch, clips, j == 0);
            uint64_t before = now_ns();
            CHECK(!drmModeAtomicCommit(fd, req[policy], 0, NULL));
            total[policy] += now_ns() - before;
        }
    }
    // Drain work from the other policy outside the measured blocks.
    // TEST_ONLY uses the same two-property request as the clipped path.
    uint64_t block[3] = {0};
    for (unsigned run = 0; run < 6; ++run) {
        unsigned policy = run < 3 ? run : 5 - run;
        unsigned flags = policy == 2 ? DRM_MODE_ATOMIC_TEST_ONLY : 0;
        drmModeAtomicReq *request = req[policy != 0];
        struct timespec delay = {.tv_nsec = 50000000};
        CHECK(!nanosleep(&delay, NULL));
        for (unsigned i = 0; i < PAIRS / 2; ++i) {
            if (!flags) {
                paint_clips(pixels, pitch, clips, !(i & 1));
            }
            uint64_t before = now_ns();
            CHECK(!drmModeAtomicCommit(fd, request, flags, NULL));
            block[policy] += now_ns() - before;
        }
    }
    printf("KMS blocks full=%" PRIu64 " clips=%" PRIu64 " test=%" PRIu64 " ns\n",
           block[0], block[1], block[2]);
    check_fenced_flip(fd, crtc, fb);
    drmModeAtomicFree(req[0]);
    drmModeAtomicFree(req[1]);
    CHECK(!drmModeDestroyPropertyBlob(fd, blob));
    printf("KMS %dx%d pairs=%d full-ns=%" PRIu64 " clips-ns=%" PRIu64 "\n",
           w, h, PAIRS, total[0], total[1]);
}

static void check_fenced_flip(int fd, uint32_t crtc, uint32_t fb) {
    drmModePlaneRes *res = drmModeGetPlaneResources(fd);
    CHECK(res && res->count_planes == 1);
    uint32_t plane = res->planes[0];
    drmModeFreePlaneResources(res);
    int in = -1;
    for (int i = 0; i < 3; ++i) {
        int out = -2;
        drmModeAtomicReq *req = drmModeAtomicAlloc();
        CHECK(req);
        add(fd, req, crtc, DRM_MODE_OBJECT_CRTC, "OUT_FENCE_PTR", (uintptr_t)&out);
        add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "FB_ID", fb);
        add(fd, req, plane, DRM_MODE_OBJECT_PLANE, "IN_FENCE_FD", i == 0 ? fd : in);
        if (i == 0) {
            CHECK(drmModeAtomicCommit(fd, req, 0, NULL) < 0 && errno == EINVAL);
            CHECK(out == -1);
        } else {
            CHECK(!drmModeAtomicCommit(fd, req, DRM_MODE_ATOMIC_TEST_ONLY, NULL));
            CHECK(out == -1);
            CHECK(!drmModeAtomicCommit(fd, req, 0, NULL));
            CHECK(out >= 0 && fcntl(out, F_GETFD) == FD_CLOEXEC);
            struct pollfd ready = {.fd = out, .events = POLLIN};
            CHECK(poll(&ready, 1, 0) == 1 && ready.revents == POLLIN);
            struct sync_fence_info fence = {0};
            struct sync_file_info info = {.num_fences = 1, .sync_fence_info = (uintptr_t)&fence};
            CHECK(!ioctl(out, SYNC_IOC_FILE_INFO, &info));
            CHECK(info.status == 1 && info.num_fences == 1 && fence.status == 1 && fence.timestamp_ns);
            if (in >= 0) CHECK(!close(in));
            in = out;
        }
        drmModeAtomicFree(req);
    }
    CHECK(!close(in));
    puts("PASS atomic input, test-only and output sync_file");
}

void present_damage(int fd, uint32_t fb, uint32_t side) {
    struct drm_mode_rect rect = {0, 0, side, side};
    uint32_t blob;
    CHECK(!drmModeCreatePropertyBlob(fd, &rect, sizeof(rect), &blob));
    drmModeAtomicReq *req = damage_request(fd, fb, blob);
    CHECK(!drmModeAtomicCommit(fd, req, 0, NULL));
    drmModeAtomicFree(req);
    CHECK(!drmModeDestroyPropertyBlob(fd, blob));
    drmModePropertyBlobRes *retained = drmModeGetPropertyBlob(fd, blob);
    CHECK(retained && retained->length == sizeof(rect) && !memcmp(retained->data, &rect, sizeof(rect)));
    drmModeFreePropertyBlob(retained);
    puts("PASS atomic plane damage and blob retention");
}
#endif

static void check_wait_vblank(int fd, uint32_t crtc) {
    drmVBlank query = {.request.type = DRM_VBLANK_RELATIVE};
    CHECK(!drmWaitVBlank(fd, &query));
    uint32_t before = query.reply.sequence;
    drmVBlank wait = {.request = {.type = DRM_VBLANK_RELATIVE, .sequence = 2}};
    CHECK(!drmWaitVBlank(fd, &wait));
    CHECK((int32_t)(wait.reply.sequence - before) >= 2);
    CHECK(wait.reply.tval_sec >= query.reply.tval_sec && wait.reply.tval_usec >= 0 &&
          wait.reply.tval_usec < 1000000);
    uint64_t cookie = UINT64_C(0xa891fe65b1234567);
    drmVBlank request = {.request = {
        .type = DRM_VBLANK_EVENT | DRM_VBLANK_NEXTONMISS,
        .sequence = before, .signal = cookie,
    }};
    CHECK(!drmWaitVBlank(fd, &request));
    CHECK((int32_t)(request.reply.sequence - wait.reply.sequence) > 0);
    struct pollfd pfd = {.fd = fd, .events = POLLIN};
    CHECK(poll(&pfd, 1, 2000) == 1 && pfd.revents == POLLIN);
    struct drm_event_vblank event;
    CHECK(read(fd, &event, sizeof(event)) == sizeof(event));
    CHECK(event.base.type == DRM_EVENT_VBLANK && event.base.length == sizeof(event));
    CHECK(event.sequence == request.reply.sequence && event.user_data == cookie &&
          event.crtc_id == crtc && event.tv_usec < 1000000);
    puts("PASS legacy vblank query, blocking wait and next-on-miss event");
}

// A flip acknowledges the software transfer. Check the separately
// scheduled virtual CRTC clock through libdrm and a real blocking poll.
void check_sequences(int fd, uint32_t crtc) {
    check_wait_vblank(fd, crtc);
    uint64_t previous, last_ns;
    CHECK(!drmCrtcGetSequence(fd, crtc, &previous, &last_ns));
    enum { SAMPLES = 16 };
    uint64_t total = 0, maximum = 0;
    for (unsigned i = 0; i < SAMPLES; i++) {
        uint64_t id = UINT64_C(0x12ae456700000000) | i;
        uint64_t target;
        uint32_t flags = i == 0 ? DRM_CRTC_SEQUENCE_RELATIVE : DRM_CRTC_SEQUENCE_NEXT_ON_MISS;
        uint64_t request = i == 0 ? 2 : previous + 1;
        CHECK(!drmCrtcQueueSequence(fd, crtc, flags, request, &target, id));
        CHECK(target > previous);
        struct pollfd pfd = {.fd = fd, .events = POLLIN};
        CHECK(poll(&pfd, 1, 2000) == 1 && pfd.revents == POLLIN);
        struct drm_event_crtc_sequence event;
        CHECK(read(fd, &event, sizeof(event)) == sizeof(event));
        struct timespec ts;
        CHECK(!clock_gettime(CLOCK_MONOTONIC, &ts));
        uint64_t now = (uint64_t)ts.tv_sec * 1000000000 + ts.tv_nsec;
        CHECK(event.base.type == DRM_EVENT_CRTC_SEQUENCE && event.base.length == sizeof(event));
        CHECK(event.sequence == target && event.user_data == id && event.time_ns > 0);
        uint64_t stamp = event.time_ns;
        CHECK(stamp > last_ns && stamp <= now);
        CHECK(stamp == target * UINT64_C(1000000000) / 60);
        total += now - stamp;
        if (now - stamp > maximum) maximum = now - stamp;
        last_ns = stamp;
        previous = target;
    }
    printf("PASS virtual CRTC events=%d lag-mean-ns=%" PRIu64 " max-ns=%" PRIu64 "\n",
           SAMPLES, total / SAMPLES, maximum);
}
