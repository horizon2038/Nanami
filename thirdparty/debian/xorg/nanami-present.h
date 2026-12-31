/* Included by modesetting/present.c for the linear DRI3 module. The KMS
 * device snapshots a flip before reporting completion. Keep the regular
 * screen FB alive so Present can copy back and unflip at any time. */
#include <xf86drmMode.h>
#include "dumb_bo.h"

extern uint32_t nanami_dri3_framebuffer(PixmapPtr, int, uint32_t, uint32_t);

static uint32_t
nanami_flip_target(RRCrtcPtr crtc, PixmapPtr pixmap)
{
    if (!crtc || !pixmap || crtc->pScreen != pixmap->drawable.pScreen)
        return 0;

    ScreenPtr screen = crtc->pScreen;
    ScrnInfoPtr scrn = xf86ScreenToScrn(screen);
    modesettingPtr ms = modesettingPTR(scrn);
    drmmode_ptr mode = &ms->drmmode;
    xf86CrtcConfigPtr config = XF86_CRTC_CONFIG_PTR(scrn);
    if (!scrn->vtSema || !mode->pageflip || !mode->fb_id ||
        !mode->front_bo.dumb || mode->shadow_enable || mode->sprites_visible ||
        mode->dri2_flipping || config->num_crtc != 1 ||
        config->crtc[0] != crtc->devPrivate || scrn->depth != 24 ||
        pixmap->drawable.depth != 24 || pixmap->drawable.bitsPerPixel != 32 ||
        pixmap->drawable.width != screen->width ||
        pixmap->drawable.height != screen->height)
        return 0;

    xf86CrtcPtr target = config->crtc[0];
    drmmode_crtc_private_ptr kms = target->driver_private;
    if (!kms || !kms->mode_crtc || !xf86_crtc_on(target) ||
        target->rotation != RR_Rotate_0 || target->transformPresent ||
        target->x || target->y || target->mode.HDisplay != screen->width ||
        target->mode.VDisplay != screen->height || kms->rotate_bo.dumb ||
        kms->prime_pixmap)
        return 0;

    return nanami_dri3_framebuffer(pixmap, ms->fd, mode->front_bo.dumb->handle,
                                    kms->cursor_bo ? kms->cursor_bo->handle : 0);
}

static Bool
ms_present_check_flip(RRCrtcPtr crtc, WindowPtr window, PixmapPtr pixmap,
                      Bool sync_flip, PresentFlipReason *reason)
{
    return crtc && window->drawable.pScreen == crtc->pScreen &&
           nanami_flip_target(crtc, pixmap) != 0;
}

static Bool
nanami_page_flip(ScreenPtr screen, uint32_t fb, uint64_t event_id,
                 Bool sync_flip, Bool unflip)
{
    ScrnInfoPtr scrn = xf86ScreenToScrn(screen);
    modesettingPtr ms = modesettingPTR(scrn);
    xf86CrtcConfigPtr config = XF86_CRTC_CONFIG_PTR(scrn);
    if (!fb || !scrn->vtSema || config->num_crtc != 1)
        return FALSE;

    xf86CrtcPtr target = config->crtc[0];
    drmmode_crtc_private_ptr kms = target->driver_private;
    if (!kms || !kms->mode_crtc || !xf86_crtc_on(target))
        return FALSE;

    struct ms_present_vblank_event *event = calloc(1, sizeof(*event));
    if (!event)
        return FALSE;

    event->event_id = event_id;
    event->unflip = unflip;
    uint32_t seq = ms_drm_queue_alloc(target, event, ms_present_vblank_handler,
                                       ms_present_vblank_abort);
    if (!seq) {
        free(event);
        return FALSE;
    }
    uint32_t flags = DRM_MODE_PAGE_FLIP_EVENT;
    if (!sync_flip && ms->drmmode.can_async_flip)
        flags |= DRM_MODE_PAGE_FLIP_ASYNC;
    if (drmModePageFlip(ms->fd, kms->mode_crtc->crtc_id, fb, flags,
                        (void *)(uintptr_t)seq)) {
        ms_drm_abort_seq(scrn, seq);
        return FALSE;
    }
    ms->drmmode.present_flipping = !unflip;
    return TRUE;
}

static Bool
ms_present_flip(RRCrtcPtr crtc, uint64_t event_id, uint64_t target_msc,
                PixmapPtr pixmap, Bool sync_flip)
{
    /* The drawable and the active mode can change while awaiting vblank. */
    uint32_t fb = nanami_flip_target(crtc, pixmap);
    return fb && nanami_page_flip(crtc->pScreen, fb, event_id, sync_flip, FALSE);
}

static void
ms_present_unflip(ScreenPtr screen, uint64_t event_id)
{
    ScrnInfoPtr scrn = xf86ScreenToScrn(screen);
    modesettingPtr ms = modesettingPTR(scrn);
    if (nanami_page_flip(screen, ms->drmmode.fb_id, event_id, TRUE, TRUE))
        return;

    /* Present must always receive one completion, even after loss of VT. */
    ms->drmmode.present_flipping = FALSE;
    if (scrn->vtSema)
        xf86SetDesiredModes(scrn);
    present_event_notify(event_id, 0, 0);
}
