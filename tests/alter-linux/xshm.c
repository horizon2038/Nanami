/* Exercise actual Xorg MIT-SHM transfers, not just isolated SysV mappings.
 * No compiler sysroot is required; LP64 declarations are checked separately
 * against installed Xlib/Xext headers before the Linux fixture is built. */
typedef unsigned long ProbeId;
typedef struct _XDisplay ProbeDisplay;
typedef struct _XGC *ProbeGC;
struct probe_shm {
    ProbeId segment;
    int id;
    char *address;
    int readonly;
};
struct probe_error {
    int type;
    ProbeDisplay *display;
    ProbeId resource;
    unsigned long serial;
    unsigned char error, request, minor;
};
struct probe_image_prefix {
    int width, height, xoffset, format;
    char *data;
};

#ifdef NANAMI_XSHM_CHECK_LAYOUT
#include <X11/Xlib.h>
#include <X11/extensions/XShm.h>
#include <stddef.h>
#ifdef __linux__
#include <sys/shm.h>
_Static_assert(sizeof(struct shmid_ds) == 112, "shmid_ds size");
_Static_assert(offsetof(struct ipc_perm, uid) == 4 && offsetof(struct ipc_perm, gid) == 8 &&
               offsetof(struct ipc_perm, cuid) == 12 && offsetof(struct ipc_perm, cgid) == 16,
               "ipc_perm owner and creator");
#endif
_Static_assert(sizeof(struct probe_shm) == sizeof(XShmSegmentInfo), "SHM layout");
_Static_assert(offsetof(struct probe_shm, id) == offsetof(XShmSegmentInfo, shmid), "SHM ID");
_Static_assert(offsetof(struct probe_shm, address) == offsetof(XShmSegmentInfo, shmaddr), "SHM address");
_Static_assert(offsetof(struct probe_shm, readonly) == offsetof(XShmSegmentInfo, readOnly), "SHM rights");
_Static_assert(sizeof(struct probe_error) == sizeof(XErrorEvent), "X error layout");
_Static_assert(offsetof(struct probe_error, error) == offsetof(XErrorEvent, error_code), "X error code");
_Static_assert(offsetof(struct probe_image_prefix, data) == offsetof(XImage, data), "X image data");
int main(void) { return 0; }
#else
extern int printf(const char *, ...);
extern long syscall(long, ...);
extern int *__errno_location(void);
extern ProbeDisplay *XOpenDisplay(const char *);
extern int XCloseDisplay(ProbeDisplay *);
extern int XDefaultScreen(ProbeDisplay *);
extern int XDefaultDepth(ProbeDisplay *, int);
extern void *XDefaultVisual(ProbeDisplay *, int);
extern ProbeId XDefaultRootWindow(ProbeDisplay *);
extern ProbeGC XDefaultGC(ProbeDisplay *, int);
extern int XSync(ProbeDisplay *, int);
extern int (*XSetErrorHandler(int (*)(ProbeDisplay *, struct probe_error *)))(ProbeDisplay *, struct probe_error *);
extern int XShmQueryVersion(ProbeDisplay *, int *, int *, int *);
extern int XShmPixmapFormat(ProbeDisplay *);
extern int XShmAttach(ProbeDisplay *, struct probe_shm *);
extern int XShmDetach(ProbeDisplay *, struct probe_shm *);
extern void *XShmCreateImage(ProbeDisplay *, void *, unsigned int, int, char *, struct probe_shm *, unsigned int, unsigned int);
extern ProbeId XCreatePixmap(ProbeDisplay *, ProbeId, unsigned int, unsigned int, unsigned int);
extern ProbeId XShmCreatePixmap(ProbeDisplay *, ProbeId, char *, struct probe_shm *, unsigned int, unsigned int, unsigned int);
extern int XFreePixmap(ProbeDisplay *, ProbeId);
extern int XShmPutImage(ProbeDisplay *, ProbeId, ProbeGC, void *, int, int, int, int, unsigned int, unsigned int, int);
extern int XShmGetImage(ProbeDisplay *, ProbeId, void *, int, int, unsigned long);
extern void *XGetImage(ProbeDisplay *, ProbeId, int, int, unsigned int, unsigned int, unsigned long, int);
extern unsigned long XGetPixel(void *, int, int);
extern int XPutPixel(void *, int, int, unsigned long);
extern int XDestroyImage(void *);
extern int XSetForeground(ProbeDisplay *, ProbeGC, unsigned long);
extern int XFillRectangle(ProbeDisplay *, ProbeId, ProbeGC, int, int, unsigned int, unsigned int);

enum { WIDTH = 128, HEIGHT = 64, BYTES = 256 * 1024, ZPIXMAP = 2 };
static unsigned int errors;
static int error_handler(ProbeDisplay *display, struct probe_error *error) {
    (void)display;
    ++errors;
    printf("XSHM-XERROR error=%u major=%u minor=%u resource=%lu\n",
        error->error, error->request, error->minor, error->resource);
    return 0;
}

static unsigned long pattern(int x, int y, unsigned long mask) {
    return (0x3377aaUL ^ (unsigned long)x * 0x10101UL
        ^ (unsigned long)y * 0x110bUL) & mask;
}

static int verify_image(void *image, unsigned long mask, unsigned long color, int patterned) {
    for (int y = 0; y < HEIGHT; ++y) {
        for (int x = 0; x < WIDTH; ++x) {
            unsigned long expected = color;
            if (patterned) { expected = pattern(x, y, mask); }
            unsigned long actual = XGetPixel(image, x, y) & mask;
            if (actual != expected) {
                printf("XSHM-PIXEL-MISMATCH x=%d y=%d expected=%lu actual=%lu\n",
                    x, y, expected, actual);
                return 0;
            }
        }
    }
    return 1;
}

int main(void) {
    int result = 1, attached = 0, major = 0, minor = 0, shared_pixmaps = 0;
    struct probe_shm shared = {.id = -1};
    ProbeId pixmap = 0, direct = 0;
    void *image = 0, *readback = 0;
    ProbeDisplay *display = XOpenDisplay(0);
    if (display == 0) { printf("XSHM-FAIL open-display\n"); return 1; }
    XSetErrorHandler(error_handler);
    if (!XShmQueryVersion(display, &major, &minor, &shared_pixmaps)) {
        printf("XSHM-FAIL extension-unavailable\n");
        goto cleanup;
    }
    printf("XSHM-VERSION major=%d minor=%d shared-pixmaps=%d\n", major, minor, shared_pixmaps);
    int screen = XDefaultScreen(display), depth = XDefaultDepth(display, screen);
    if (depth <= 0 || depth > 32) { printf("XSHM-FAIL depth=%d\n", depth); goto cleanup; }
    unsigned long mask = (1UL << depth) - 1;
    const unsigned long source = 0x3377aaUL & mask, changed = 0xabcdefUL & mask;
    ProbeId root = XDefaultRootWindow(display);
    ProbeGC gc = XDefaultGC(display, screen);
    shared.id = (int)syscall(29, 0L, (unsigned long)BYTES, 01000L | 0600L);
    if (shared.id < 0) { printf("XSHM-FAIL shmget errno=%d\n", *__errno_location()); goto cleanup; }
    /* Xorg compares IPC_STAT with the credentials on the X11 socket. */
    unsigned int info[28] = {0};
    unsigned int uid = (unsigned int)syscall(107), gid = (unsigned int)syscall(108);
    if (syscall(31, (long)shared.id, 2L, info)) {
        printf("XSHM-FAIL IPC_STAT errno=%d\n", *__errno_location());
        goto cleanup;
    }
    printf("XSHM-OWNER client=%u:%u owner=%u:%u creator=%u:%u\n",
           uid, gid, info[1], info[2], info[3], info[4]);
    int owner_ok = info[1] == uid && info[2] == gid && info[3] == uid && info[4] == gid;
    shared.address = (char *)syscall(30, (long)shared.id, 0L, 0L);
    if (shared.address == (char *)-1) {
        shared.address = 0;
        printf("XSHM-FAIL shmat errno=%d\n", *__errno_location());
        goto cleanup;
    }
    if (!XShmAttach(display, &shared)) { printf("XSHM-FAIL attach-send\n"); goto cleanup; }
    XSync(display, 0);
    if (errors != 0) { printf("XSHM-FAIL attach-ack\n"); goto cleanup; }
    attached = 1;
    image = XShmCreateImage(display, XDefaultVisual(display, screen), depth, ZPIXMAP,
        shared.address, &shared, WIDTH, HEIGHT);
    if (image == 0) { printf("XSHM-FAIL create-image\n"); goto cleanup; }
    for (int y = 0; y < HEIGHT; ++y) {
        for (int x = 0; x < WIDTH; ++x) { XPutPixel(image, x, y, pattern(x, y, mask)); }
    }
    pixmap = XCreatePixmap(display, root, WIDTH, HEIGHT, depth);
    if (pixmap == 0 || !XShmPutImage(display, pixmap, gc, image, 0, 0, 0, 0, WIDTH, HEIGHT, 0)) {
        printf("XSHM-FAIL put-send\n"); goto cleanup;
    }
    XSync(display, 0);
    if (errors != 0) { printf("XSHM-FAIL put-ack\n"); goto cleanup; }
    readback = XGetImage(display, pixmap, 0, 0, WIDTH, HEIGHT, ~0UL, ZPIXMAP);
    if (readback == 0 || !verify_image(readback, mask, 0, 1)) {
        printf("XSHM-FAIL server-read-client-bytes\n"); goto cleanup;
    }
    XDestroyImage(readback);
    readback = 0;
    XSetForeground(display, gc, changed);
    XFillRectangle(display, pixmap, gc, 0, 0, WIDTH, HEIGHT);
    if (!XShmGetImage(display, pixmap, image, 0, 0, ~0UL)) {
        printf("XSHM-FAIL get-send\n"); goto cleanup;
    }
    XSync(display, 0);
    if (errors != 0 || !verify_image(image, mask, changed, 0)) {
        printf("XSHM-FAIL client-read-server-bytes\n"); goto cleanup;
    }
    printf("XSHM-TRANSFER-PASS depth=%d bidirectional=1\n", depth);
    if (shared_pixmaps && XShmPixmapFormat(display) == ZPIXMAP) {
        direct = XShmCreatePixmap(display, root, shared.address, &shared, WIDTH, HEIGHT, depth);
        XSetForeground(display, gc, source);
        XFillRectangle(display, direct, gc, 0, 0, WIDTH, HEIGHT);
        XSync(display, 0);
        if (errors != 0 || !verify_image(image, mask, source, 0)) {
            printf("XSHM-FAIL direct-shared-pixmap\n"); goto cleanup;
        }
        printf("XSHM-PIXMAP-PASS shared-server-write=1\n");
    } else { printf("XSHM-PIXMAP-NOT-ADVERTISED\n"); }
    if (!owner_ok) { printf("XSHM-FAIL IPC_STAT credentials\n"); goto cleanup; }
    result = 0;
cleanup:
    if (readback != 0) { XDestroyImage(readback); }
    if (direct != 0) { XFreePixmap(display, direct); }
    if (pixmap != 0) { XFreePixmap(display, pixmap); }
    if (attached) { XShmDetach(display, &shared); }
    XSync(display, 0);
    if (image != 0) {
        /* Never pass a SysV address to an ordinary image-data destructor. */
        ((struct probe_image_prefix *)image)->data = 0;
        XDestroyImage(image);
    }
    if (shared.address != 0) { (void)syscall(67, shared.address); }
    if (shared.id >= 0) { (void)syscall(31, (long)shared.id, 0L, 0L); }
    XCloseDisplay(display);
    printf("XSHM-STATUS=%d errors=%u\n", result, errors);
    return result || errors != 0;
}
#endif
