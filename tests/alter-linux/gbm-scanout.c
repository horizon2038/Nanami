/* Exercise the private Zink GBM backend and Alter/Linux display import.
 * No modeset, page flip or writes to the active display.
 */
#define _GNU_SOURCE
#include <drm.h>
#include <drm_fourcc.h>
#include <fcntl.h>
#include <gbm.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <unistd.h>

#define CHECK(condition) do { if (!(condition)) { \
    fprintf(stderr, "failed at line %d: %s\n", __LINE__, #condition); \
    exit(1); \
} } while (0)

static void control(int fd, unsigned long command, void *data)
{
    if (ioctl(fd, command, data)) {
        fprintf(stderr, "ioctl %#lx ", command);
        perror("failed");
        exit(1);
    }
}

static void check_frame(int card, struct gbm_device *device, uint32_t format)
{
    const uint64_t linear = DRM_FORMAT_MOD_LINEAR;
    const uint32_t width = 1920, height = 1080;
    struct gbm_bo *image = gbm_bo_create_with_modifiers2(
        device, width, height, format, &linear, 1,
        GBM_BO_USE_SCANOUT | GBM_BO_USE_RENDERING);
    CHECK(image && gbm_bo_get_modifier(image) == linear && gbm_bo_get_plane_count(image) == 1);
    uint32_t pitch = gbm_bo_get_stride_for_plane(image, 0);
    CHECK(pitch >= width * 4);

    struct drm_prime_handle prime = {.fd = gbm_bo_get_fd_for_plane(image, 0)};
    CHECK(prime.fd >= 0);
    control(card, DRM_IOCTL_PRIME_FD_TO_HANDLE, &prime);
    CHECK(close(prime.fd) == 0);
    /* A fullscreen opaque surface can drop alpha without changing RGB. */
    struct drm_mode_fb_cmd2 fb = {
        .width = width, .height = height, .pixel_format = DRM_FORMAT_XRGB8888,
        .handles = {prime.handle}, .pitches = {pitch},
        .offsets = {gbm_bo_get_offset(image, 0)},
    };
    control(card, DRM_IOCTL_MODE_ADDFB2, &fb);
    CHECK(fb.fb_id);
    struct drm_gem_close drop = {.handle = prime.handle};
    control(card, DRM_IOCTL_GEM_CLOSE, &drop);
    control(card, DRM_IOCTL_MODE_RMFB, &fb.fb_id);
    gbm_bo_destroy(image);
}

int main(void)
{
    int card = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    CHECK(card >= 0);
    char name[32] = {0};
    struct drm_version version = {.name = name, .name_len = sizeof(name) - 1};
    control(card, DRM_IOCTL_VERSION, &version);
    CHECK(!strcmp(name, "nanami"));
    int render = open("/dev/dri/renderD128", O_RDWR | O_CLOEXEC);
    CHECK(render >= 0);
    struct gbm_device *device = gbm_create_device(render);
    CHECK(device);
    for (unsigned i = 0; i < 3; i++) {
        check_frame(card, device, DRM_FORMAT_ARGB8888);
        check_frame(card, device, DRM_FORMAT_XRGB8888);
    }
    gbm_device_destroy(device);
    CHECK(close(render) == 0);
    CHECK(close(card) == 0);
    puts("GBM-SCANOUT-PASS");
    return 0;
}
