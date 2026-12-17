/* Public HTTPS workload for stock Surf. Tested at 800x600, scale 1 and
 * TrueColor. A layout, locale or redirect change must fail the measurement. */
#ifndef NANAMI_SURF_GOOGLE_H
#define NANAMI_SURF_GOOGLE_H

#define GOOGLE_HOME "https://www.google.com/?hl=en"
#define GOOGLE_IMAGES "https://www.google.com/imghp?hl=en"
enum { IMAGES_X = 621, IMAGES_Y = 29 };

static int title_ends_with(const char *actual, const char *suffix) {
    unsigned long size = length(actual), count = length(suffix);
    return size >= count && equal(actual + size - count, suffix);
}

static int google_paint(AppDisplay *display, int images) {
    /* Sample the wordmark, then the search field's two horizontal edges.
     * The destination reuses that logo. Require the extra blue Images
     * lettering below its right end before clearing Surf's hover title. */
    void *image = XGetImage(display, candidate, 260, 100, 280, 8, ~0UL, 2);
    if (!image) { return 0; }
    unsigned int blue = 0, red = 0, yellow = 0, green = 0;
    for (int y = 0; y < 8; ++y) {
        for (int x = 0; x < 280; ++x) {
            unsigned long p = XGetPixel(image, x, y);
            unsigned int r = (p >> 16) & 255, g = (p >> 8) & 255, b = p & 255;
            blue += r < 100 && g < 180 && b > 220;
            red += r > 200 && g < 100 && b < 100;
            yellow += r > 230 && g > 155 && g < 215 && b < 60;
            green += r < 80 && g > 140 && b < 120;
        }
    }
    XDestroyImage(image);
    if (blue < 100 || red < 100 || yellow < 60 || green < 30) { return 0; }
    image = XGetImage(display, candidate, 400, 174, 32, 65, ~0UL, 2);
    if (!image) { return 0; }
    int top = 0, bottom = 0;
    for (int y = 0; y < 65; ++y) {
        int edge = 0;
        for (int x = 0; x < 32; ++x) {
            edge += (XGetPixel(image, x, y) & 0xffffff) == 0xdadce0;
        }
        top |= y < 14 && edge >= 28;
        bottom |= y >= 48 && edge >= 28;
    }
    XDestroyImage(image);
    if (!top || !bottom) { return 0; }
    if (!images) { return 1; }
    image = XGetImage(display, candidate, 488, 132, 56, 36, ~0UL, 2);
    if (!image) { return 0; }
    unsigned int ink = 0;
    for (int y = 0; y < 36; ++y) {
        for (int x = 0; x < 56; ++x) {
            ink += (XGetPixel(image, x, y) & 0xffffff) == 0x4285f4;
        }
    }
    XDestroyImage(image);
    return ink >= 12;
}

/* The Images anchor loads separately. Surf shows its destination on hover.
 * Verify the exact link before sending any button event on a live site. */
static int await_images_link(AppDisplay *display, unsigned long launch) {
    struct app_pollfd socket = {XConnectionNumber(display), 1, 0};
    unsigned long deadline = stamp() + 90000000000UL;
    unsigned long retry = 0;
    while (stamp() < deadline) {
        while (XPending(display)) {
            union app_event event;
            XNextEvent(display, &event);
            if (event.structure.type == 17 && event.structure.window == candidate) { return 0; }
        }
        char *name = 0;
        int match = XFetchName(display, candidate, &name) && name
            && title_ends_with(name, " | " GOOGLE_IMAGES);
        if (name) { XFree(name); }
        if (match) {
            printf("SURF-LINK ready-ns=%lu\n", stamp() - launch);
            return 1;
        }
        /* WebKit may insert the link under a stationary pointer without
         * reporting the new URI. Re-enter it after the label is visible. */
        if (stamp() >= retry) {
            void *image = XGetImage(display, candidate, 594, 22, 48, 15, ~0UL, 2);
            if (!image) { return 0; }
            unsigned int text = 0;
            for (int y = 0; y < 15; ++y) {
                for (int x = 0; x < 48; ++x) {
                    text += (XGetPixel(image, x, y) & 0xffffff) < 0x808080;
                }
            }
            XDestroyImage(image);
            if (text >= 32) {
                if (!move_pointer(display, IMAGES_X, 66)
                    || !move_pointer(display, IMAGES_X, IMAGES_Y)) { return 0; }
                XFlush(display);
                retry = stamp() + 1000000000UL;
            } else {
                retry = stamp() + 100000000UL;
            }
        }
        if (!XPending(display) && poll(&socket, 1, 100) < 0) { return 0; }
    }
    printf("SURF-INTERACTIVE-FAIL missing-images-link\n");
    return 0;
}

#endif
