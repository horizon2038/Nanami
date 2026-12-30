/*
 * DRI3 for Alter's software modesetting screen. The display card and
 * the per-client render node have different authority. Only linear,
 * coherent CPU memory from the session can back these fb pixmaps.
 */
#ifdef HAVE_DIX_CONFIG_H
#include "dix-config.h"
#endif
#include <fcntl.h>
#include <linux/dma-buf.h>
#include <sys/ioctl.h>
#include <sys/mman.h>
#include <sys/stat.h>
#include <unistd.h>
#include <drm_fourcc.h>
#include <xf86drm.h>
#include <xf86drmMode.h>
#include "xf86.h"
#include "dri3.h"
#include "misyncshm.h"
#include "pixmapstr.h"

struct display {
    const char *node;
    DestroyPixmapProcPtr destroy;
};

struct mapping {
    int fd;
    void *pixels;
    size_t bytes;
    CARD16 width, height;
    int pitch;
    int card;
    uint32_t fb;
};

static DevPrivateKeyRec screen_key, pixmap_key;

static struct display *display_for(ScreenPtr screen)
{
    return dixLookupPrivate(&screen->devPrivates, &screen_key);
}

static int open_node(ScreenPtr screen, RRProviderPtr provider, int *fd)
{
    if (provider)
        return BadMatch;

    *fd = open(display_for(screen)->node, O_RDWR | O_CLOEXEC);
    return *fd >= 0 ? Success : BadAccess;
}

static void release_mapping(struct mapping *map)
{
    struct dma_buf_sync sync = {.flags = DMA_BUF_SYNC_RW | DMA_BUF_SYNC_END};
    if (map->fb)
        drmModeRmFB(map->card, map->fb);
    munmap(map->pixels, map->bytes);
    ioctl(map->fd, DMA_BUF_IOCTL_SYNC, &sync);
    close(map->fd);
}

static Bool destroy_pixmap(PixmapPtr pixmap)
{
    ScreenPtr screen = pixmap->drawable.pScreen;
    struct display *state = display_for(screen);
    struct mapping *map = dixLookupPrivate(&pixmap->devPrivates, &pixmap_key);
    struct mapping last = {0};

    if (pixmap->refcnt == 1)
        last = *map;
    screen->DestroyPixmap = state->destroy;
    Bool ok = screen->DestroyPixmap(pixmap);
    state->destroy = screen->DestroyPixmap;
    screen->DestroyPixmap = destroy_pixmap;
    if (last.pixels)
        release_mapping(&last);
    return ok;
}

static PixmapPtr import_pixmap(ScreenPtr screen, CARD8 count, const int *fds,
                               CARD16 width, CARD16 height, const CARD32 *strides,
                               const CARD32 *offsets, CARD8 depth, CARD8 bpp,
                               CARD64 modifier)
{
    if (count != 1 || (depth != 24 && depth != 32) || bpp != 32 ||
        !width || !height || offsets[0] || strides[0] < width * 4u ||
        strides[0] > INT_MAX || strides[0] % 4 ||
        (modifier != DRM_FORMAT_MOD_LINEAR && modifier != DRM_FORMAT_MOD_INVALID))
        return NULL;

    /* Do not infer the buffer size from the untrusted X11 request. The
     * DMA-BUF ioctl also rejects regular files and read-only aliases. */
    struct stat st;
    uint64_t bytes = (uint64_t)height * strides[0];
    if (bytes > UINT32_MAX || fstat(fds[0], &st) || st.st_size < (off_t)bytes)
        return NULL;

    struct mapping map = {.bytes = bytes, .fd = fcntl(fds[0], F_DUPFD_CLOEXEC, 0)};
    if (map.fd < 0)
        return NULL;
    struct dma_buf_sync sync = {.flags = DMA_BUF_SYNC_RW | DMA_BUF_SYNC_START};
    if (ioctl(map.fd, DMA_BUF_IOCTL_SYNC, &sync)) {
        close(map.fd);
        return NULL;
    }
    map.pixels = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, map.fd, 0);
    if (map.pixels == MAP_FAILED) {
        sync.flags |= DMA_BUF_SYNC_END;
        ioctl(map.fd, DMA_BUF_IOCTL_SYNC, &sync);
        close(map.fd);
        return NULL;
    }
    PixmapPtr pixmap = screen->CreatePixmap(screen, 0, 0, depth, 0);
    if (!pixmap || !screen->ModifyPixmapHeader(pixmap, width, height, depth, bpp,
                                                strides[0], map.pixels)) {
        if (pixmap)
            screen->DestroyPixmap(pixmap);
        release_mapping(&map);
        return NULL;
    }
    struct mapping *backing = dixLookupPrivate(&pixmap->devPrivates, &pixmap_key);
    map.width = width;
    map.height = height;
    map.pitch = strides[0];
    *backing = map;
    return pixmap;
}

/* KMS retains the buffer while the FB exists. Release each temporary GEM
 * handle immediately and drop the FB with the last pixmap reference. */
uint32_t nanami_dri3_framebuffer(PixmapPtr, int, uint32_t, uint32_t);

uint32_t nanami_dri3_framebuffer(PixmapPtr pixmap, int card,
                                 uint32_t front, uint32_t cursor)
{
    if (!dixPrivateKeyRegistered(&pixmap_key))
        return 0;
    struct mapping *map = dixLookupPrivate(&pixmap->devPrivates, &pixmap_key);
    if (!map->pixels || map->pixels != pixmap->devPrivate.ptr ||
        pixmap->drawable.width != map->width || pixmap->drawable.height != map->height ||
        pixmap->devKind != map->pitch)
        return 0;
    if (map->fb)
        return map->card == card ? map->fb : 0;

    uint32_t handles[4] = {0}, pitches[4] = {map->pitch}, offsets[4] = {0};
    if (drmPrimeFDToHandle(card, map->fd, &handles[0]) != 0)
        return 0;
    /* PRIME can return an existing handle. Never close a DDX-owned BO. */
    if (handles[0] == front || handles[0] == cursor)
        return 0;

    uint32_t fb = 0;
    int ret = drmModeAddFB2(card, map->width, map->height, DRM_FORMAT_XRGB8888,
                            handles, pitches, offsets, &fb, 0);
    drmCloseBufferHandle(card, handles[0]);
    if (ret != 0)
        return 0;
    map->card = card;
    map->fb = fb;
    return fb;
}

static int export_pixmap(ScreenPtr screen, PixmapPtr pixmap, int *fds,
                         uint32_t *strides, uint32_t *offsets, uint64_t *modifier)
{
    struct mapping *map = dixLookupPrivate(&pixmap->devPrivates, &pixmap_key);
    if (!map->pixels || map->pixels != pixmap->devPrivate.ptr ||
        (uint64_t)pixmap->drawable.height * pixmap->devKind > map->bytes)
        return 0;
    fds[0] = fcntl(map->fd, F_DUPFD_CLOEXEC, 0);
    if (fds[0] < 0)
        return 0;
    strides[0] = pixmap->devKind;
    offsets[0] = 0;
    *modifier = DRM_FORMAT_MOD_LINEAR;
    return 1;
}

static int export_single(ScreenPtr screen, PixmapPtr pixmap, CARD16 *stride,
                         CARD32 *size)
{
    int fd;
    uint32_t pitch, offset;
    uint64_t modifier;
    if (pixmap->devKind > UINT16_MAX ||
        export_pixmap(screen, pixmap, &fd, &pitch, &offset, &modifier) != 1)
        return -1;
    *stride = pitch;
    *size = pitch * pixmap->drawable.height;
    return fd;
}

static int formats(ScreenPtr screen, CARD32 *count, CARD32 **out)
{
    *out = calloc(2, sizeof(**out));
    if (!*out)
        return FALSE;
    (*out)[0] = DRM_FORMAT_XRGB8888;
    (*out)[1] = DRM_FORMAT_ARGB8888;
    *count = 2;
    return TRUE;
}

static int modifiers(ScreenPtr screen, uint32_t format, uint32_t *count,
                     uint64_t **out)
{
    if (format != DRM_FORMAT_XRGB8888 && format != DRM_FORMAT_ARGB8888)
        return FALSE;
    *out = malloc(sizeof(**out));
    if (!*out)
        return FALSE;
    **out = DRM_FORMAT_MOD_LINEAR;
    *count = 1;
    return TRUE;
}

static int drawable_modifiers(DrawablePtr drawable, uint32_t format,
                              uint32_t *count, uint64_t **out)
{
    return modifiers(drawable->pScreen, format, count, out);
}

static const dri3_screen_info_rec info = {
    .version = 2,
    .open = open_node,
    .fd_from_pixmap = export_single,
    .pixmap_from_fds = import_pixmap,
    .fds_from_pixmap = export_pixmap,
    .get_formats = formats,
    .get_modifiers = modifiers,
    .get_drawable_modifiers = drawable_modifiers,
};

Bool nanami_dri3_init(ScreenPtr screen, int card);

Bool nanami_dri3_init(ScreenPtr screen, int card)
{
    ScrnInfoPtr scrn = xf86ScreenToScrn(screen);
    const char *node = xf86FindOptionValue(scrn->options, "NanamiRenderNode");
    if (!node)
        return TRUE;

    drmVersionPtr version = drmGetVersion(card);
    if (!version)
        return FALSE;
    Bool supported = version->name && !strcmp(version->name, "nanami");
    drmFreeVersion(version);
    if (!supported ||
        !dixRegisterPrivateKey(&screen_key, PRIVATE_SCREEN, sizeof(struct display)) ||
        !dixRegisterPrivateKey(&pixmap_key, PRIVATE_PIXMAP, sizeof(struct mapping)))
        return FALSE;

    display_for(screen)->node = node;
    int fd;
    if (open_node(screen, NULL, &fd) != Success)
        return FALSE;
    version = drmGetVersion(fd);
    close(fd);
    if (!version)
        return FALSE;
    supported = version->name && !strcmp(version->name, "virtio_gpu");
    drmFreeVersion(version);
    // Without glamor the DDX must register the server's shared memory
    // fence callbacks itself. Mesa passes an idle fence for every image.
    if (!supported || !miSyncShmScreenInit(screen) || !dri3_screen_init(screen, &info))
        return FALSE;
    // Both init calls can grow and relocate screen->devPrivates.
    // Resolve the key again before installing the pixmap wrapper.
    display_for(screen)->destroy = screen->DestroyPixmap;
    screen->DestroyPixmap = destroy_pixmap;
    xf86DrvMsg(scrn->scrnIndex, X_INFO, "Nanami linear DRI3 enabled on %s\n", node);
    return TRUE;
}
