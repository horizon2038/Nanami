/* Verify Xorg DRI3 fd passing and Present on the actual session display. */
#define _GNU_SOURCE
#include <drm/drm.h>
#include <drm/drm_fourcc.h>
#include <errno.h>
#include <inttypes.h>
#include <time.h>
#include <fcntl.h>
#include <linux/dma-buf.h>
#include <poll.h>
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <unistd.h>
#include <xcb/dri3.h>
#include <xcb/present.h>
#include <xcb/sync.h>
#include <X11/xshmfence.h>
#include "dri3.h"

#define CHECK(ok) do { if (!(ok)) { \
    fprintf(stderr, "DRI3 failure at line %d: %s\n", __LINE__, #ok); exit(1); } } while (0)

static void check_x(xcb_connection_t *c, xcb_void_cookie_t cookie) {
    xcb_generic_error_t *err = xcb_request_check(c, cookie);
    if (err) {
        fprintf(stderr, "X11 error %u in request %u.%u\n",
                err->error_code, err->major_code, err->minor_code);
        exit(1);
    }
}

static void check_node(xcb_connection_t *c, xcb_window_t window) {
    xcb_dri3_open_reply_t *r = xcb_dri3_open_reply(c, xcb_dri3_open(c, window, 0), NULL);
    CHECK(r && r->nfd == 1);
    int fd = xcb_dri3_open_reply_fds(c, r)[0];
    free(r);
    char name[32] = {0};
    struct drm_version version = {.name = name, .name_len = sizeof(name) - 1};
    CHECK(ioctl(fd, DRM_IOCTL_VERSION, &version) == 0 && !strcmp(name, "virtio_gpu"));
    CHECK(ioctl(fd, DRM_IOCTL_SET_MASTER, 0) == -1 && errno == EACCES);
    close(fd);
}

static void reject_import(xcb_connection_t *c, xcb_window_t win, int fd,
                          uint16_t side, uint32_t pitch, uint32_t offset) {
    int copy = dup(fd);
    CHECK(copy >= 0);
    xcb_generic_error_t *e = xcb_request_check(c, xcb_dri3_pixmap_from_buffers_checked(
        c, xcb_generate_id(c), win, 1, side, side, pitch, offset, 0, 0, 0, 0, 0, 0,
        24, 32, DRM_FORMAT_MOD_LINEAR, &copy));
    CHECK(e && e->error_code == XCB_ALLOC);
    free(e);
}

static uint64_t now_ns(void) {
    struct timespec t;
    CHECK(!clock_gettime(CLOCK_MONOTONIC, &t));
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static void present(xcb_connection_t *c, xcb_window_t window, xcb_pixmap_t pixmap,
                    uint32_t serial, uint32_t event, uint8_t opcode, xcb_sync_fence_t fence) {
    check_x(c, xcb_present_pixmap_checked(c, window, pixmap, serial, 0, 0, 0, 0, 0, 0, fence,
                                         XCB_PRESENT_OPTION_COPY, 0, 0, 0, 0, NULL));
    int complete = 0, idle = 0;
    while (!complete || !idle) {
        xcb_generic_event_t *msg = xcb_poll_for_event(c);
        if (!msg) {
            struct pollfd fd = {.fd = xcb_get_file_descriptor(c), .events = POLLIN};
            CHECK(!xcb_connection_has_error(c) && poll(&fd, 1, 5000) == 1 && (fd.revents & POLLIN));
            continue;
        }
        xcb_ge_generic_event_t *ge = (void *)msg;
        CHECK(msg->response_type == XCB_GE_GENERIC && ge->extension == opcode);
        if (ge->event_type == XCB_PRESENT_COMPLETE_NOTIFY) {
            xcb_present_complete_notify_event_t *e = (void *)msg;
            CHECK(e->event == event && e->window == window && e->serial == serial);
            CHECK(e->kind == XCB_PRESENT_COMPLETE_KIND_PIXMAP && e->mode == XCB_PRESENT_COMPLETE_MODE_COPY);
            complete = 1;
        } else if (ge->event_type == XCB_PRESENT_IDLE_NOTIFY) {
            xcb_present_idle_notify_event_t *e = (void *)msg;
            CHECK(e->event == event && e->window == window && e->serial == serial && e->pixmap == pixmap);
            CHECK(e->idle_fence == fence);
            idle = 1;
        }
        free(msg);
    }
}

struct dri3_target {
    xcb_connection_t *connection;
    xcb_window_t window;
    xcb_pixmap_t pixmap;
    xcb_sync_fence_t fence;
    struct xshmfence *idle;
    uint32_t event, serial, pitch, size, side;
    uint8_t opcode;
    int fd;
    uint32_t *alias;
    uint32_t *dest;
};

struct dri3_target *open_dri3(uint32_t side) {
    xcb_connection_t *c = xcb_connect(NULL, NULL);
    CHECK(c && !xcb_connection_has_error(c));
    xcb_screen_t *s = xcb_setup_roots_iterator(xcb_get_setup(c)).data;
    CHECK(s && s->root_depth == 24);
    xcb_window_t win = xcb_generate_id(c);
    check_x(c, xcb_create_window_checked(c, 24, win, s->root, 24, 24, side, side, 0,
                                         XCB_WINDOW_CLASS_INPUT_OUTPUT, s->root_visual, 0, NULL));
    check_x(c, xcb_map_window_checked(c, win));
    check_node(c, win);
    int card = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    struct drm_mode_create_dumb bo = {.width = side, .height = side, .bpp = 32};
    CHECK(card >= 0 && !ioctl(card, DRM_IOCTL_MODE_CREATE_DUMB, &bo));
    CHECK(bo.pitch >= side * 4 && bo.pitch <= UINT16_MAX && bo.size == bo.pitch * side);
    struct drm_prime_handle prime = {.handle = bo.handle, .flags = DRM_CLOEXEC | DRM_RDWR};
    CHECK(!ioctl(card, DRM_IOCTL_PRIME_HANDLE_TO_FD, &prime));
    struct drm_prime_handle ro = {.handle = bo.handle, .flags = DRM_CLOEXEC};
    CHECK(!ioctl(card, DRM_IOCTL_PRIME_HANDLE_TO_FD, &ro));
    close(card);
    reject_import(c, win, ro.fd, side, bo.pitch, 0);
    close(ro.fd);
    reject_import(c, win, prime.fd, side, bo.pitch - 4, 0);
    reject_import(c, win, prime.fd, side, bo.pitch + 4, 0);
    reject_import(c, win, prime.fd, side, bo.pitch, 4);
    uint32_t *alias = mmap(NULL, bo.size, PROT_READ, MAP_SHARED, prime.fd, 0);
    CHECK(alias != MAP_FAILED);
    xcb_pixmap_t pixmap = xcb_generate_id(c);
    // libxcb owns prime.fd after this call.
    check_x(c, xcb_dri3_pixmap_from_buffer_checked(c, pixmap, win, bo.size, side, side,
                                                  bo.pitch, 24, 32, prime.fd));
    xcb_dri3_buffer_from_pixmap_reply_t *r = xcb_dri3_buffer_from_pixmap_reply(
        c, xcb_dri3_buffer_from_pixmap(c, pixmap), NULL);
    CHECK(r && r->nfd == 1 && r->stride == bo.pitch && r->size == bo.size);
    int fd = xcb_dri3_buffer_from_pixmap_reply_fds(c, r)[0];
    free(r);
    const xcb_query_extension_reply_t *ext = xcb_get_extension_data(c, &xcb_present_id);
    CHECK(ext && ext->present);
    uint32_t event = xcb_generate_id(c);
    check_x(c, xcb_present_select_input_checked(c, event, win,
        XCB_PRESENT_EVENT_MASK_COMPLETE_NOTIFY | XCB_PRESENT_EVENT_MASK_IDLE_NOTIFY));
    struct dri3_target *target = calloc(1, sizeof(*target));
    CHECK(target && bo.size <= UINT32_MAX);
    *target = (struct dri3_target){
        .connection = c, .window = win, .pixmap = pixmap, .event = event,
        .opcode = ext->major_opcode, .fd = fd, .alias = alias,
        .pitch = bo.pitch, .size = bo.size, .side = side,
    };
    // Mesa uses this DRI3 path for each swapchain image. Require Xorg to
    // map the fence and update the client's original mapping on Present.
    int fence_fd = xshmfence_alloc_shm();
    CHECK(fence_fd >= 0);
    target->idle = xshmfence_map_shm(fence_fd);
    CHECK(target->idle);
    target->fence = xcb_generate_id(c);
    check_x(c, xcb_dri3_fence_from_fd_checked(c, pixmap, target->fence, 0, fence_fd));
    xcb_dri3_fd_from_fence_reply_t *reply = xcb_dri3_fd_from_fence_reply(
        c, xcb_dri3_fd_from_fence(c, pixmap, target->fence), NULL);
    CHECK(reply && reply->nfd == 1);
    int returned = xcb_dri3_fd_from_fence_reply_fds(c, reply)[0];
    free(reply);
    struct xshmfence *remote = xshmfence_map_shm(returned);
    CHECK(remote && !xshmfence_query(remote));
    CHECK(!xshmfence_trigger(remote) && xshmfence_query(target->idle));
    xshmfence_unmap_shm(remote);
    CHECK(!close(returned));
    return target;
}

// The recipient takes ownership. Keep the X server's returned descriptor
// for CPU synchronization when validating the separate donor mapping.
int dri3_fd(const struct dri3_target *t) {
    int fd = fcntl(t->fd, F_DUPFD_CLOEXEC, 0);
    CHECK(fd >= 0);
    return fd;
}

uint32_t dri3_stride(const struct dri3_target *t) { return t->pitch; }
uint32_t dri3_size(const struct dri3_target *t) { return t->size; }

static void sync_cpu(struct dri3_target *t, uint64_t flags) {
    struct dma_buf_sync sync = {.flags = flags};
    CHECK(!ioctl(t->fd, DMA_BUF_IOCTL_SYNC, &sync));
}

static void write_pixels(struct dri3_target *t, const uint32_t *pixels, int undo_compute) {
    if (!t->dest) {
        t->dest = mmap(NULL, t->size, PROT_READ | PROT_WRITE, MAP_SHARED, t->fd, 0);
        CHECK(t->dest != MAP_FAILED);
    }
    sync_cpu(t, DMA_BUF_SYNC_START | DMA_BUF_SYNC_WRITE);
    for (uint32_t y = 0; y < t->side; ++y) {
        uint32_t *row = t->dest + y * (t->pitch / 4);
        if (undo_compute) {
            for (uint32_t x = 0; x < t->side; ++x) {
                uint32_t i = y * t->side + x;
                row[x] = (pixels[i] ^ i) & 0xffffff;
            }
        } else {
            memcpy(row, pixels + y * t->side, t->side * 4);
        }
    }
    sync_cpu(t, DMA_BUF_SYNC_END | DMA_BUF_SYNC_WRITE);
}

void copy_dri3(struct dri3_target *t, const uint32_t *pixels) {
    write_pixels(t, pixels, 0);
}

const uint32_t *read_dri3(struct dri3_target *t) {
    CHECK(t->pitch == t->side * 4);
    sync_cpu(t, DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
    return t->alias;
}

void end_read_dri3(struct dri3_target *t) {
    sync_cpu(t, DMA_BUF_SYNC_END | DMA_BUF_SYNC_READ);
}

void show_dri3(struct dri3_target *t) {
    xshmfence_reset(t->idle);
    CHECK(!xshmfence_query(t->idle));
    present(t->connection, t->window, t->pixmap, ++t->serial, t->event, t->opcode, t->fence);
    CHECK(xshmfence_query(t->idle));
}

static void release_views(struct dri3_target *t) {
    if (t->dest) CHECK(!munmap(t->dest, t->size));
    CHECK(!munmap(t->alias, t->size));
    CHECK(!close(t->fd));
    t->fd = -1;
}

void close_dri3(struct dri3_target *t) {
    if (t->fd >= 0) release_views(t);
    check_x(t->connection, xcb_sync_destroy_fence_checked(t->connection, t->fence));
    xshmfence_unmap_shm(t->idle);
    check_x(t->connection, xcb_free_pixmap_checked(t->connection, t->pixmap));
    puts("PASS DRI3 render node, PRIME roundtrip and Present complete+idle copy");
    sleep(5);
    xcb_destroy_window(t->connection, t->window);
    xcb_disconnect(t->connection);
    free(t);
}

void present_dri3(const uint32_t *pixels, uint32_t side) {
    struct dri3_target *t = open_dri3(side);
    write_pixels(t, pixels, 1);
    sync_cpu(t, DMA_BUF_SYNC_START | DMA_BUF_SYNC_READ);
    CHECK(!memcmp(t->alias, t->dest, t->size));
    end_read_dri3(t);
    release_views(t);
    show_dri3(t);
    uint64_t start = now_ns();
    for (uint32_t i = 0; i < 64; ++i)
        show_dri3(t);
    printf("Present copy complete+idle mean-ns=%" PRIu64 "\n", (now_ns() - start) / 64);
    close_dri3(t);
}

// Fullscreen on a single unrotated output with the Nanami DRI3 module.
// Check both page flips and the return to the ordinary screen pixmap.
struct flip_image {
    xcb_pixmap_t pixmap;
    xcb_sync_fence_t fence;
    struct xshmfence *idle;
};

static struct flip_image flip_image(xcb_connection_t *c, xcb_window_t window,
                                    uint16_t width, uint16_t height, int card,
                                    uint32_t color) {
    struct drm_mode_create_dumb bo = {.width = width, .height = height, .bpp = 32};
    CHECK(!ioctl(card, DRM_IOCTL_MODE_CREATE_DUMB, &bo));
    CHECK(bo.pitch >= width * 4u && bo.pitch <= UINT16_MAX && bo.size <= UINT32_MAX);
    struct drm_prime_handle prime = {.handle = bo.handle, .flags = DRM_CLOEXEC | DRM_RDWR};
    CHECK(!ioctl(card, DRM_IOCTL_PRIME_HANDLE_TO_FD, &prime));
    struct drm_mode_destroy_dumb destroy = {.handle = bo.handle};
    CHECK(!ioctl(card, DRM_IOCTL_MODE_DESTROY_DUMB, &destroy));
    uint32_t *pixels = mmap(NULL, bo.size, PROT_READ | PROT_WRITE, MAP_SHARED, prime.fd, 0);
    CHECK(pixels != MAP_FAILED);
    struct dma_buf_sync sync = {.flags = DMA_BUF_SYNC_START | DMA_BUF_SYNC_WRITE};
    CHECK(!ioctl(prime.fd, DMA_BUF_IOCTL_SYNC, &sync));
    for (size_t i = 0; i < bo.size / 4; i++)
        pixels[i] = color;
    sync.flags = DMA_BUF_SYNC_END | DMA_BUF_SYNC_WRITE;
    CHECK(!ioctl(prime.fd, DMA_BUF_IOCTL_SYNC, &sync));
    CHECK(!munmap(pixels, bo.size));

    struct flip_image image = {.pixmap = xcb_generate_id(c), .fence = xcb_generate_id(c)};
    check_x(c, xcb_dri3_pixmap_from_buffer_checked(c, image.pixmap, window, bo.size,
                                                  width, height, bo.pitch, 24, 32, prime.fd));
    int fd = xshmfence_alloc_shm();
    CHECK(fd >= 0);
    image.idle = xshmfence_map_shm(fd);
    CHECK(image.idle);
    check_x(c, xcb_dri3_fence_from_fd_checked(c, image.pixmap, image.fence, 0, fd));
    return image;
}

static xcb_ge_generic_event_t *next_present(xcb_connection_t *c, uint8_t opcode) {
    xcb_generic_event_t *msg;
    while (!(msg = xcb_poll_for_event(c))) {
        struct pollfd fd = {.fd = xcb_get_file_descriptor(c), .events = POLLIN};
        CHECK(!xcb_connection_has_error(c) && poll(&fd, 1, 5000) == 1 && (fd.revents & POLLIN));
    }
    xcb_ge_generic_event_t *ge = (void *)msg;
    CHECK(msg->response_type == XCB_GE_GENERIC && ge->extension == opcode);
    return ge;
}

void present_dri3_flips(void) {
    xcb_connection_t *c = xcb_connect(NULL, NULL);
    CHECK(c && !xcb_connection_has_error(c));
    xcb_screen_t *s = xcb_setup_roots_iterator(xcb_get_setup(c)).data;
    CHECK(s && s->root_depth == 24);
    uint16_t width = s->width_in_pixels, height = s->height_in_pixels;
    xcb_window_t window = xcb_generate_id(c);
    uint32_t override = 1;
    check_x(c, xcb_create_window_checked(c, 24, window, s->root, 0, 0, width, height, 0,
        XCB_WINDOW_CLASS_INPUT_OUTPUT, s->root_visual, XCB_CW_OVERRIDE_REDIRECT, &override));
    check_x(c, xcb_map_window_checked(c, window));
    check_node(c, window);
    const xcb_query_extension_reply_t *ext = xcb_get_extension_data(c, &xcb_present_id);
    CHECK(ext && ext->present);
    uint32_t event = xcb_generate_id(c);
    check_x(c, xcb_present_select_input_checked(c, event, window,
        XCB_PRESENT_EVENT_MASK_COMPLETE_NOTIFY | XCB_PRESENT_EVENT_MASK_IDLE_NOTIFY));
    int card = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    CHECK(card >= 0);
    xcb_present_query_capabilities_reply_t *caps = xcb_present_query_capabilities_reply(
        c, xcb_present_query_capabilities(c, window), NULL);
    CHECK(caps && (caps->capabilities & XCB_PRESENT_CAPABILITY_ASYNC));
    free(caps);
    // Retire more than the KMS limit of 64 imported handles over these cycles.
    for (uint32_t cycle = 0; cycle < 34; cycle++) {
        struct flip_image images[3];
        const uint32_t color = 0x201040 + cycle;
        const uint32_t first = 1 + cycle * 3;
        uint32_t idle = 0;
        for (unsigned i = 0; i < 3; i++) {
            images[i] = flip_image(c, window, width, height, card, color + (i << 20));
            uint32_t options = i == 2 ? XCB_PRESENT_OPTION_COPY :
                               (cycle & 1) ? XCB_PRESENT_OPTION_ASYNC : 0;
            check_x(c, xcb_present_pixmap_checked(c, window, images[i].pixmap, first + i,
                0, 0, 0, 0, 0, 0, images[i].fence, options, 0, 0, 0, 0, NULL));
            unsigned complete = 0;
            const uint32_t released = i == 2 ? 7 : i;
            while (!complete || idle != released) {
                xcb_ge_generic_event_t *ge = next_present(c, ext->major_opcode);
                if (ge->event_type == XCB_PRESENT_COMPLETE_NOTIFY) {
                    xcb_present_complete_notify_event_t *e = (void *)ge;
                    CHECK(e->event == event && e->window == window && e->serial == first + i);
                    CHECK(!complete && e->kind == XCB_PRESENT_COMPLETE_KIND_PIXMAP);
                    CHECK(e->mode == (i == 2 ? XCB_PRESENT_COMPLETE_MODE_COPY
                                               : XCB_PRESENT_COMPLETE_MODE_FLIP));
                    complete = 1;
                } else {
                    CHECK(ge->event_type == XCB_PRESENT_IDLE_NOTIFY);
                    xcb_present_idle_notify_event_t *e = (void *)ge;
                    unsigned id = e->serial - first;
                    CHECK(e->event == event && e->window == window && id <= i);
                    CHECK(e->pixmap == images[id].pixmap && e->idle_fence == images[id].fence);
                    CHECK((released & (1u << id)) && !(idle & (1u << id)));
                    idle |= 1u << id;
                }
                free(ge);
            }
            if (i != 2)
                CHECK(!xshmfence_query(images[i].idle));
        }
        // The ordinary screen must contain the third image after unflip.
        xcb_get_image_reply_t *reply = xcb_get_image_reply(c, xcb_get_image(
            c, XCB_IMAGE_FORMAT_Z_PIXMAP, window, width / 2, height / 2, 1, 1, 0xffffff), NULL);
        CHECK(reply && xcb_get_image_data_length(reply) == 4);
        uint32_t pixel;
        memcpy(&pixel, xcb_get_image_data(reply), sizeof(pixel));
        CHECK((pixel & 0xffffff) == color + (2 << 20));
        free(reply);
        for (unsigned i = 0; i < 3; i++) {
            CHECK(xshmfence_query(images[i].idle));
            check_x(c, xcb_sync_destroy_fence_checked(c, images[i].fence));
            xshmfence_unmap_shm(images[i].idle);
            check_x(c, xcb_free_pixmap_checked(c, images[i].pixmap));
        }
    }
    CHECK(!close(card));
    check_x(c, xcb_destroy_window_checked(c, window));
    xcb_disconnect(c);
    puts("PASS DRI3 fullscreen 68 flips, 34 copy returns and 102 idle fences");
}
