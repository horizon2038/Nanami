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
                    uint32_t serial, uint32_t event, uint8_t opcode) {
    check_x(c, xcb_present_pixmap_checked(c, window, pixmap, serial, 0, 0, 0, 0, 0, 0, 0,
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
            idle = 1;
        }
        free(msg);
    }
}

void present_dri3(const uint32_t *pixels, uint32_t side) {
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
    uint32_t *dest = mmap(NULL, bo.size, PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
    CHECK(dest != MAP_FAILED);
    struct dma_buf_sync sync = {.flags = DMA_BUF_SYNC_START | DMA_BUF_SYNC_WRITE};
    CHECK(!ioctl(fd, DMA_BUF_IOCTL_SYNC, &sync));
    for (uint32_t y = 0; y < side; ++y) {
        for (uint32_t x = 0; x < side; ++x) {
            uint32_t i = y * side + x;
            dest[y * (bo.pitch / 4) + x] = (pixels[i] ^ i) & 0xffffff;
        }
    }
    sync.flags = DMA_BUF_SYNC_END | DMA_BUF_SYNC_WRITE;
    CHECK(!ioctl(fd, DMA_BUF_IOCTL_SYNC, &sync));
    CHECK(!memcmp(alias, dest, bo.size));
    CHECK(!munmap(dest, bo.size) && !munmap(alias, bo.size));
    close(fd);
    const xcb_query_extension_reply_t *ext = xcb_get_extension_data(c, &xcb_present_id);
    CHECK(ext && ext->present);
    uint32_t event = xcb_generate_id(c);
    check_x(c, xcb_present_select_input_checked(c, event, win,
        XCB_PRESENT_EVENT_MASK_COMPLETE_NOTIFY | XCB_PRESENT_EVENT_MASK_IDLE_NOTIFY));
    present(c, win, pixmap, 1, event, ext->major_opcode);
    uint64_t start = now_ns();
    for (uint32_t i = 0; i < 64; ++i)
        present(c, win, pixmap, i + 2, event, ext->major_opcode);
    printf("Present copy complete+idle mean-ns=%" PRIu64 "\n", (now_ns() - start) / 64);
    check_x(c, xcb_free_pixmap_checked(c, pixmap));
    puts("PASS DRI3 render node, PRIME roundtrip and Present complete+idle copy");
    sleep(5);
    xcb_destroy_window(c, win);
    xcb_disconnect(c);
}
