/* Present a checked Vulkan readback on Alter's virtual KMS display. */
#define _POSIX_C_SOURCE 200809L
#include <drm/drm.h>
#include <drm/drm_fourcc.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>

static void control(int fd, unsigned long request, void *data) {
    if (ioctl(fd, request, data)) {
        fprintf(stderr, "DRM ioctl %#lx failed\n", request);
        perror("ioctl");
        exit(EXIT_FAILURE);
    }
}

void present_kms(const uint32_t *pixels, uint32_t side) {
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
    control(donor, DRM_IOCTL_MODE_CREATE_DUMB, &buf);
    struct drm_prime_handle shared = {.handle = buf.handle, .flags = DRM_RDWR | DRM_CLOEXEC};
    control(donor, DRM_IOCTL_PRIME_HANDLE_TO_FD, &shared);
    if (fcntl(shared.fd, F_GETFD) != FD_CLOEXEC || lseek(shared.fd, 0, SEEK_END) != (off_t)buf.size) {
        fprintf(stderr, "Invalid PRIME descriptor\n");
        exit(EXIT_FAILURE);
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
    control(fd, DRM_IOCTL_MODE_SETCRTC, &crtc);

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
    control(fd, DRM_IOCTL_MODE_PAGE_FLIP, &flip);
    struct pollfd wait = {.fd = fd, .events = POLLIN};
    struct drm_event_vblank event;
    if (poll(&wait, 1, 2000) != 1 || !(wait.revents & POLLIN) ||
        read(fd, &event, sizeof(event)) != sizeof(event) || event.base.type != DRM_EVENT_FLIP_COMPLETE ||
        event.crtc_id != controller || event.user_data != flip.user_data) {
        fprintf(stderr, "Missing or incorrect virtual flip completion\n");
        exit(EXIT_FAILURE);
    }
    // Let the external display check capture this frame before teardown.
    sleep(5);
    if (munmap(base, buf.size)) {
        perror("munmap");
        exit(EXIT_FAILURE);
    }
    control(fd, DRM_IOCTL_MODE_RMFB, &fb.fb_id);
    close(fd);
}
