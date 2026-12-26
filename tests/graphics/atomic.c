/* Exercise actual libdrm discovery and request marshaling. */
#define _GNU_SOURCE
#include <errno.h>
#include <poll.h>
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
