/* FreeBSD amd64 libc and libdrm headers. Generate CPU pixels to isolate
 * the virtual KMS, cross-file PRIME and event path from Vulkan rendering. */
#include <sys/types.h>
#include <sys/param.h>
#include <sys/cpuset.h>
#include <sys/stat.h>
#include <sys/socket.h>
#include <sys/uio.h>
#include <dirent.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <drm/drm.h>
#include <drm/drm_fourcc.h>
#include <xf86drm.h>
#include <xf86drmMode.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <stdint.h>
#include <string.h>
#include <unistd.h>

#define CHECK(test) do { if (!(test)) return __LINE__; } while (0)
#define CONTROL(fd, request, data) CHECK(ioctl(fd, request, data) == 0)
#define SIDE 256

void present_atomic(int fd, uint32_t connector, uint32_t crtc, uint32_t fb,
                    const struct drm_mode_modeinfo *mode);

// Close the only local DMA-BUF descriptor after sending it. The packet
// must retain the backing allocation until a successful receive.
static int transfer(int *fd) {
    int pair[2];
    CHECK(!socketpair(AF_UNIX, SOCK_STREAM | SOCK_CLOEXEC, 0, pair));
    char tag = 'G';
    struct iovec payload = {.iov_base = &tag, .iov_len = 1};
    union {
        struct cmsghdr align;
        unsigned char bytes[CMSG_SPACE(sizeof(int))];
    } control = {0};
    struct msghdr msg = {
        .msg_iov = &payload, .msg_iovlen = 1,
        .msg_control = control.bytes, .msg_controllen = sizeof(control.bytes),
    };
    struct cmsghdr *c = CMSG_FIRSTHDR(&msg);
    CHECK(c);
    c->cmsg_level = SOL_SOCKET;
    c->cmsg_type = SCM_RIGHTS;
    c->cmsg_len = CMSG_LEN(sizeof(int));
    memcpy(CMSG_DATA(c), fd, sizeof(*fd));
    CHECK(sendmsg(pair[0], &msg, 0) == 1);
    CHECK(!close(*fd));
    CHECK(!close(pair[0]));

    tag = 0;
    memset(control.bytes, 0xff, sizeof(control.bytes));
    msg.msg_flags = -1;
    CHECK(recvmsg(pair[1], &msg, MSG_CMSG_CLOEXEC) == 1);
    CHECK(!msg.msg_flags && tag == 'G');
    c = CMSG_FIRSTHDR(&msg);
    CHECK(c && c->cmsg_level == SOL_SOCKET && c->cmsg_type == SCM_RIGHTS &&
          c->cmsg_len == CMSG_LEN(sizeof(int)) && !CMSG_NXTHDR(&msg, c));
    memcpy(fd, CMSG_DATA(c), sizeof(*fd));
    CHECK(fcntl(*fd, F_GETFD) == FD_CLOEXEC);
    CHECK(!close(pair[1]));
    return 0;
}

int main(void) {
    cpuset_t affinity;
    CHECK(!cpuset_getaffinity(CPU_LEVEL_WHICH, CPU_WHICH_TID, -1, sizeof(affinity), &affinity));
    CHECK(!CPU_EMPTY(&affinity));
    DIR *directory = opendir("/dev/dri");
    CHECK(directory);
    struct dirent *entry;
    int found = 0;
    while ((entry = readdir(directory))) {
        if (strcmp(entry->d_name, "card0")) continue;
        CHECK(entry->d_namlen == 5 && entry->d_type == DT_CHR && entry->d_fileno);
        ++found;
    }
    CHECK(found == 1);
    CHECK(!closedir(directory));
    struct stat node, opened;
    CHECK(!stat("/dev/dri/card0", &node) && S_ISCHR(node.st_mode));
    int fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0);
    CHECK(!fstat(fd, &opened) && S_ISCHR(opened.st_mode));
    CHECK(node.st_rdev && node.st_rdev == opened.st_rdev && node.st_ino == opened.st_ino);
    drmVersion *version = drmGetVersion(fd);
    CHECK(version && version->name && !strcmp(version->name, "nanami"));
    drmFreeVersion(version);
    CHECK(!drmDropMaster(fd) && !drmSetMaster(fd));
    // Wrong direction on the wire must not close a valid handle.
    struct drm_gem_close bad = {.handle = 1};
    CHECK(ioctl(fd, DRM_IOR(0x09, struct drm_gem_close), &bad) == -1 && errno == ENOTTY);
    uint64_t cap = 0;
    CHECK(!drmGetCap(fd, DRM_CAP_PRIME, &cap));
    CHECK((cap & (DRM_PRIME_CAP_IMPORT | DRM_PRIME_CAP_EXPORT)) ==
                 (DRM_PRIME_CAP_IMPORT | DRM_PRIME_CAP_EXPORT));
    drmModeRes *resources = drmModeGetResources(fd);
    CHECK(resources && resources->count_connectors == 1 && resources->count_crtcs == 1);
    uint32_t connector = resources->connectors[0], controller = resources->crtcs[0];
    drmModeFreeResources(resources);
    drmModeConnector *output = drmModeGetConnector(fd, connector);
    CHECK(output && output->count_modes == 1);
    drmModeModeInfo mode = output->modes[0];
    drmModeFreeConnector(output);
    CHECK(mode.hdisplay >= SIDE && mode.vdisplay >= SIDE);

    int donor = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    CHECK(donor >= 0);
    struct drm_mode_create_dumb buf = {.width = mode.hdisplay, .height = mode.vdisplay, .bpp = 32};
    CONTROL(donor, DRM_IOCTL_MODE_CREATE_DUMB, &buf);
    CHECK(buf.pitch >= buf.width * 4 && !(buf.pitch % 4) && buf.size >= buf.height * (uint64_t)buf.pitch);
    struct drm_prime_handle sharing = {.handle = buf.handle, .flags = DRM_RDWR | DRM_CLOEXEC};
    CHECK(!drmPrimeHandleToFD(donor, sharing.handle, sharing.flags, &sharing.fd));
    CHECK(fcntl(sharing.fd, F_GETFD) == FD_CLOEXEC);
    CHECK(close(donor) == 0);
    int error = transfer(&sharing.fd);
    if (error) return error;
    struct drm_prime_handle imported = {.fd = sharing.fd};
    CHECK(!drmPrimeFDToHandle(fd, imported.fd, &imported.handle));
    struct drm_mode_map_dumb map = {.handle = imported.handle};
    CONTROL(fd, DRM_IOCTL_MODE_MAP_DUMB, &map);

    uint8_t *base = mmap(NULL, buf.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, map.offset);
    CHECK(base != MAP_FAILED);
    uint8_t *alias = mmap(NULL, buf.size, PROT_READ, MAP_SHARED, sharing.fd, 0);
    CHECK(alias != MAP_FAILED);
    CHECK(close(sharing.fd) == 0);
    struct drm_mode_fb_cmd2 fb = {
        .handles = {imported.handle}, .pitches = {buf.pitch}, .width = buf.width,
        .height = buf.height, .pixel_format = DRM_FORMAT_XRGB8888,
    };
    CONTROL(fd, DRM_IOCTL_MODE_ADDFB2, &fb);
    struct drm_gem_close release = {.handle = imported.handle};
    CONTROL(fd, DRM_IOCTL_GEM_CLOSE, &release);
    present_atomic(fd, connector, controller, fb.fb_id, (const struct drm_mode_modeinfo *)&mode);
    struct pollfd wait = {.fd = fd, .events = POLLIN};
    struct drm_event_vblank event;
    CHECK(poll(&wait, 1, 1500) == 1 && (wait.revents & POLLIN));
    CHECK(read(fd, &event, sizeof(event)) == sizeof(event));
    CHECK(event.base.type == DRM_EVENT_FLIP_COMPLETE && event.crtc_id == controller &&
          event.user_data == fb.fb_id);
    for (unsigned y = 0; y < SIDE; y++) {
        uint32_t *row = (uint32_t *)(base + (size_t)y * buf.pitch);
        for (unsigned x = 0; x < SIDE; x++)
            row[x] = x + y < SIDE ? 0x00ff00 : 0xff0000;
    }
    CHECK(!memcmp(base, alias, buf.size));
    CHECK(munmap(alias, buf.size) == 0);
    struct drm_mode_crtc_page_flip flip = {
        .crtc_id = controller, .fb_id = fb.fb_id, .flags = DRM_MODE_PAGE_FLIP_EVENT,
        .user_data = ((uint64_t)connector << 32) | fb.fb_id,
    };
    CHECK(poll(&wait, 1, 0) == 0);
    CONTROL(fd, DRM_IOCTL_MODE_PAGE_FLIP, &flip);
    CHECK(poll(&wait, 1, 1500) == 1 && (wait.revents & POLLIN));
    CHECK(read(fd, &event, sizeof(event)) == sizeof(event));
    CHECK(event.base.type == DRM_EVENT_FLIP_COMPLETE && event.base.length == sizeof(event) &&
          event.crtc_id == controller && event.user_data == flip.user_data);
    // Require single consumption. This wait also permits screen capture.
    CHECK(poll(&wait, 1, 1500) == 0);
    CHECK(munmap(base, buf.size) == 0);
    CONTROL(fd, DRM_IOCTL_MODE_RMFB, &fb.fb_id);
    CHECK(close(fd) == 0);
    return 0;
}
