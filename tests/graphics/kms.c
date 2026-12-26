/* Present a checked Vulkan readback on Alter's virtual KMS display. */
#define _POSIX_C_SOURCE 200809L
#include <drm/drm.h>
#include <drm/drm_fourcc.h>
#include <fcntl.h>
#include <gbm.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

static void control(int fd, unsigned long request, void *data) {
    if (ioctl(fd, request, data)) {
        fprintf(stderr, "DRM ioctl %#lx failed\n", request);
        perror("ioctl");
        exit(EXIT_FAILURE);
    }
}

void check_sequences(int fd, uint32_t crtc);
void bench_damage(int fd, uint32_t crtc, uint32_t fb, uint8_t *pixels, uint32_t pitch,
                  const struct drm_mode_modeinfo *mode);
void present_damage(int fd, uint32_t fb, uint32_t side);
void present_atomic(int fd, uint32_t connector, uint32_t crtc, uint32_t fb,
                    const struct drm_mode_modeinfo *mode);

// Exercise both legacy cursor ABIs. The retained position overlays a
// known green region, so the external check can verify premultiplied
// alpha and detect a trail anywhere on the triangle.
static void check_cursor(int fd, uint32_t crtc) {
    const uint64_t caps[] = {DRM_CAP_CURSOR_WIDTH, DRM_CAP_CURSOR_HEIGHT};
    for (unsigned i = 0; i < 2; ++i) {
        struct drm_get_cap cap = {.capability = caps[i]};
        control(fd, DRM_IOCTL_GET_CAP, &cap);
        if (cap.value != 64) exit(EXIT_FAILURE);
    }
    struct drm_mode_create_dumb bo = {.width = 64, .height = 64, .bpp = 32};
    control(fd, DRM_IOCTL_MODE_CREATE_DUMB, &bo);
    if (bo.pitch != 256 || bo.size < 64 * bo.pitch) exit(EXIT_FAILURE);
    struct drm_mode_map_dumb map = {.handle = bo.handle};
    control(fd, DRM_IOCTL_MODE_MAP_DUMB, &map);
    uint32_t *image = mmap(NULL, bo.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.offset);
    if (image == MAP_FAILED) exit(EXIT_FAILURE);
    memset(image, 0, bo.size);
    for (unsigned y = 0; y < 32; ++y)
        for (unsigned x = 0; x < 32; ++x)
            image[y * 64 + x] = x < 16 ? 0xff0000ff : 0x80800000;
    struct drm_mode_cursor2 set = {
        .flags = DRM_MODE_CURSOR_BO | DRM_MODE_CURSOR_MOVE, .crtc_id = crtc,
        .x = -10, .y = -10, .width = 64, .height = 64, .handle = bo.handle,
        .hot_x = 1, .hot_y = 7,
    };
    control(fd, DRM_IOCTL_MODE_CURSOR2, &set);
    if (munmap(image, bo.size)) exit(EXIT_FAILURE);
    struct drm_gem_close close_bo = {.handle = bo.handle};
    control(fd, DRM_IOCTL_GEM_CLOSE, &close_bo);
    struct drm_mode_cursor move = {.flags = DRM_MODE_CURSOR_MOVE, .crtc_id = crtc};
    struct timespec start, end;
    if (clock_gettime(CLOCK_MONOTONIC, &start)) exit(EXIT_FAILURE);
    for (int i = 0; i < 128; ++i) {
        move.x = 2 * i;
        move.y = 64;
        control(fd, DRM_IOCTL_MODE_CURSOR, &move);
    }
    if (clock_gettime(CLOCK_MONOTONIC, &end)) exit(EXIT_FAILURE);
    move.x = move.y = 16;
    control(fd, DRM_IOCTL_MODE_CURSOR, &move);
    printf("KMS cursor moves=128 ns=%lld\n",
           (long long)(end.tv_sec - start.tv_sec) * 1000000000 + end.tv_nsec - start.tv_nsec);
    fflush(stdout);
}

void present_kms(const uint32_t *pixels, uint32_t side, int use_gbm, int atomic) {
    int fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        perror("card0");
        exit(EXIT_FAILURE);
    }
    char name[64] = {0};
    struct drm_version version = {.name = name, .name_len = sizeof(name) - 1};
    control(fd, DRM_IOCTL_VERSION, &version);
    if (strcmp(name, "nanami")) {
        fprintf(stderr, "Expected the Nanami virtual display, found %s\n", name);
        exit(EXIT_FAILURE);
    }

    uint32_t monitor = 0, controller = 0;
    struct drm_mode_card_res res = {
        .count_connectors = 1, .connector_id_ptr = (uintptr_t)&monitor,
        .count_crtcs = 1, .crtc_id_ptr = (uintptr_t)&controller,
    };
    control(fd, DRM_IOCTL_MODE_GETRESOURCES, &res);
    if (res.count_connectors != 1 || res.count_crtcs != 1 || !monitor || !controller) {
        fprintf(stderr, "Expected one virtual connector and CRTC\n");
        exit(EXIT_FAILURE);
    }
    struct drm_mode_modeinfo mode = {0};
    struct drm_mode_get_connector connector = {
        .connector_id = monitor, .count_modes = 1, .modes_ptr = (uintptr_t)&mode,
    };
    control(fd, DRM_IOCTL_MODE_GETCONNECTOR, &connector);
    if (connector.count_modes != 1 || mode.hdisplay < side || mode.vdisplay < side) {
        fprintf(stderr, "Expected a virtual mode large enough for the test image\n");
        exit(EXIT_FAILURE);
    }

    struct drm_mode_create_dumb buf = {.width = mode.hdisplay, .height = mode.vdisplay, .bpp = 32};
    struct drm_get_cap cap = {.capability = DRM_CAP_PRIME};
    control(fd, DRM_IOCTL_GET_CAP, &cap);
    if ((cap.value & (DRM_PRIME_CAP_IMPORT | DRM_PRIME_CAP_EXPORT)) !=
        (DRM_PRIME_CAP_IMPORT | DRM_PRIME_CAP_EXPORT)) {
        fprintf(stderr, "PRIME sharing unavailable\n");
        exit(EXIT_FAILURE);
    }
    int donor = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    if (donor < 0) {
        perror("second card0");
        exit(EXIT_FAILURE);
    }
    struct gbm_device *gbm = NULL;
    struct gbm_bo *bo = NULL;
    const uint32_t probe[] = {0x123456, 0xabcdef};
    if (use_gbm) {
        // This is an explicitly CPU-writable GBM scanout buffer. Test
        // import of its actual storage, including after GBM teardown.
        if (setenv("GBM_ALWAYS_SOFTWARE", "1", 1)) exit(EXIT_FAILURE);
        gbm = gbm_create_device(donor);
        if (!gbm) {
            perror("gbm_create_device");
            exit(EXIT_FAILURE);
        }
        bo = gbm_bo_create(gbm, buf.width, buf.height, GBM_FORMAT_XRGB8888,
                           GBM_BO_USE_WRITE | GBM_BO_USE_SCANOUT);
        if (!bo || gbm_bo_get_plane_count(bo) != 1 || gbm_bo_get_format(bo) != GBM_FORMAT_XRGB8888 ||
            gbm_bo_get_width(bo) != buf.width || gbm_bo_get_height(bo) != buf.height ||
            gbm_bo_write(bo, probe, sizeof(probe))) {
            fprintf(stderr, "GBM allocation or write failed\n");
            exit(EXIT_FAILURE);
        }
        buf.handle = gbm_bo_get_handle(bo).u32;
        buf.pitch = gbm_bo_get_stride(bo);
        buf.size = (uint64_t)buf.pitch * buf.height;
        printf("GBM backend=%s handle=%u stride=%u\n", gbm_device_get_backend_name(gbm),
               buf.handle, buf.pitch);
    } else {
        control(donor, DRM_IOCTL_MODE_CREATE_DUMB, &buf);
    }
    struct drm_prime_handle shared = {.handle = buf.handle, .flags = DRM_RDWR | DRM_CLOEXEC};
    control(donor, DRM_IOCTL_PRIME_HANDLE_TO_FD, &shared);
    off_t allocation = lseek(shared.fd, 0, SEEK_END);
    if (fcntl(shared.fd, F_GETFD) != FD_CLOEXEC || allocation < 0 ||
        (use_gbm ? allocation < (off_t)buf.size : allocation != (off_t)buf.size)) {
        fprintf(stderr, "Invalid PRIME descriptor\n");
        exit(EXIT_FAILURE);
    }
    if (use_gbm) {
        buf.size = allocation;
        gbm_bo_destroy(bo);
        gbm_device_destroy(gbm);
    }
    close(donor);
    struct drm_prime_handle imported = {.fd = shared.fd};
    control(fd, DRM_IOCTL_PRIME_FD_TO_HANDLE, &imported);
    buf.handle = imported.handle;
    imported.handle = 0;
    control(fd, DRM_IOCTL_PRIME_FD_TO_HANDLE, &imported);
    if (!buf.handle || imported.handle != buf.handle) {
        fprintf(stderr, "Inconsistent PRIME reimport\n");
        exit(EXIT_FAILURE);
    }
    struct drm_mode_map_dumb map = {.handle = buf.handle};
    control(fd, DRM_IOCTL_MODE_MAP_DUMB, &map);
    if (buf.pitch < buf.width * 4 || buf.pitch % 4 || buf.size < (uint64_t)buf.pitch * buf.height) {
        fprintf(stderr, "Invalid scanout buffer layout\n");
        exit(EXIT_FAILURE);
    }
    uint8_t *base = mmap(NULL, buf.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.offset);
    if (base == MAP_FAILED) {
        perror("mmap");
        exit(EXIT_FAILURE);
    }
    uint8_t *alias = mmap(NULL, buf.size, PROT_READ, MAP_SHARED, shared.fd, 0);
    if (alias == MAP_FAILED) {
        perror("PRIME mmap");
        exit(EXIT_FAILURE);
    }
    close(shared.fd);
    if (use_gbm) {
        if (memcmp(alias, probe, sizeof(probe))) {
            fprintf(stderr, "GBM contents lost across PRIME export\n");
            exit(EXIT_FAILURE);
        }
        memset(base, 0, sizeof(probe));
    }
    struct drm_mode_fb_cmd2 fb = {
        .width = buf.width, .height = buf.height, .pixel_format = DRM_FORMAT_XRGB8888,
        .handles = {buf.handle}, .pitches = {buf.pitch},
    };
    control(fd, DRM_IOCTL_MODE_ADDFB2, &fb);
    struct drm_gem_close release = {.handle = buf.handle};
    control(fd, DRM_IOCTL_GEM_CLOSE, &release);
    struct drm_mode_crtc crtc = {
        .set_connectors_ptr = (uintptr_t)&monitor, .count_connectors = 1, .crtc_id = controller,
        .fb_id = fb.fb_id, .mode_valid = 1, .mode = mode,
    };
    if (atomic) {
        // The final triangle must become visible through a damage-only
        // update. Start with a black modeset and compare both copy policies.
        present_atomic(fd, monitor, controller, fb.fb_id, &mode);
        bench_damage(fd, controller, fb.fb_id, base, buf.pitch, &mode);
    } else control(fd, DRM_IOCTL_MODE_SETCRTC, &crtc);

    // Undo the compute pass and convert RGBA8 to DRM XRGB8888. Only these
    // pixels change between the initial black modeset and the flip.
    for (uint32_t y = 0; y < side; ++y) {
        uint32_t *row = (uint32_t *)(base + (size_t)y * buf.pitch);
        for (uint32_t x = 0; x < side; ++x) {
            uint32_t i = y * side + x;
            uint32_t p = pixels[i] ^ i;
            row[x] = ((p & 255) << 16) | (p & 0xff00) | ((p >> 16) & 255);
        }
    }
    if (memcmp(alias, base, buf.size) || munmap(alias, buf.size)) {
        fprintf(stderr, "PRIME mappings did not retain shared storage\n");
        exit(EXIT_FAILURE);
    }
    struct drm_mode_crtc_page_flip flip = {
        .crtc_id = controller, .fb_id = fb.fb_id, .flags = DRM_MODE_PAGE_FLIP_EVENT,
        .user_data = fb.fb_id,
    };
    if (!atomic) control(fd, DRM_IOCTL_MODE_PAGE_FLIP, &flip);
    struct pollfd wait = {.fd = fd, .events = POLLIN};
    struct drm_event_vblank event;
    if (poll(&wait, 1, 2000) != 1 || !(wait.revents & POLLIN) ||
        read(fd, &event, sizeof(event)) != sizeof(event) || event.base.type != DRM_EVENT_FLIP_COMPLETE ||
        event.crtc_id != controller || event.user_data != flip.user_data) {
        fprintf(stderr, "Missing or incorrect virtual flip completion\n");
        exit(EXIT_FAILURE);
    }
    if (atomic) present_damage(fd, fb.fb_id, side);
    check_sequences(fd, controller);
    check_cursor(fd, controller);
    // Let the external display check capture this frame before teardown.
    sleep(5);
    struct drm_mode_cursor hide = {.flags = DRM_MODE_CURSOR_BO, .crtc_id = controller};
    control(fd, DRM_IOCTL_MODE_CURSOR, &hide);
    if (munmap(base, buf.size)) {
        perror("munmap");
        exit(EXIT_FAILURE);
    }
    control(fd, DRM_IOCTL_MODE_RMFB, &fb.fb_id);
    close(fd);
}
