/* Display seven X11 shapes over a flat window on a disposable desktop.
 * Each reference frame contains one padded 64x64 premultiplied BGRA plane.
 * The pointer stays wherever the user placed it before starting the test. */
#define _DEFAULT_SOURCE
#include <X11/Xlib.h>
#include <X11/cursorfont.h>
#include <X11/extensions/Xfixes.h>
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>

enum { SIDE = 64 };

static int sample(Display *d, FILE *reference, unsigned index, unsigned shape) {
    XFixesCursorImage *image = XFixesGetCursorImage(d);
    if (!image || !image->width || !image->height ||
        image->width > SIDE || image->height > SIDE ||
        image->xhot >= image->width || image->yhot >= image->height)
        return 3;
    uint8_t pixels[SIDE * SIDE * 4] = {0};
    unsigned ink = 0;
    for (unsigned y = 0; y < image->height; ++y) {
        for (unsigned x = 0; x < image->width; ++x) {
            uint32_t argb = image->pixels[y * image->width + x];
            for (unsigned channel = 0; channel < 4; ++channel)
                pixels[(y * SIDE + x) * 4 + channel] = argb >> (channel * 8);
            ink += (argb >> 24) != 0;
        }
    }
    if (!ink || fwrite(pixels, sizeof pixels, 1, reference) != 1 || fflush(reference))
        return 4;
    printf("frame=%u shape=%u pos=%d,%d hot=%u,%u ink=%u\n", index, shape,
           image->x, image->y, image->xhot, image->yhot, ink);
    fflush(stdout);
    XFree(image);
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2) {
        fprintf(stderr, "usage: %s new-reference.bgra\n", argv[0]);
        return 1;
    }
    Display *d = XOpenDisplay(NULL);
    int event, error;
    if (!d || !XFixesQueryExtension(d, &event, &error)) return 2;
    FILE *reference = fopen(argv[1], "wbx");
    if (!reference) return 3;
    int s = DefaultScreen(d);
    XSetWindowAttributes attributes = {.override_redirect = True, .background_pixel = 0x073750};
    Window w = XCreateWindow(d, RootWindow(d, s), 0, 0, DisplayWidth(d, s), DisplayHeight(d, s),
                             0, CopyFromParent, InputOutput, CopyFromParent,
                             CWOverrideRedirect | CWBackPixel, &attributes);
    XMapRaised(d, w);
    const unsigned shapes[] = {XC_xterm, XC_crosshair, XC_hand2, XC_sb_h_double_arrow,
                               XC_left_ptr, XC_fleur, XC_xterm};
    for (unsigned i = 0; i < sizeof shapes / sizeof *shapes; ++i) {
        Cursor cursor = XCreateFontCursor(d, shapes[i]);
        XDefineCursor(d, w, cursor);
        XSync(d, False);
        usleep(300000);
        int result = sample(d, reference, i, shapes[i]);
        if (result) return result;
        // Allow an independent scanout capture after the reference is ready.
        usleep(1200000);
        XFreeCursor(d, cursor);
    }
    XDestroyWindow(d, w);
    XCloseDisplay(d);
    if (fclose(reference)) return 5;
    puts("POINTER-SHAPES-PASS");
    return 0;
}
