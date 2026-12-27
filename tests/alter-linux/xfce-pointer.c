/* Visual and input probe for a disposable Xfce desktop. Move the pointer
 * through Honoka, not XTest. Close with Ctrl+C to remove the two stripes. */
#include <X11/Xlib.h>
#include <stdio.h>
#include <unistd.h>

static void stripe(Display *d, Window root, int y, unsigned width, unsigned long color) {
    XSetWindowAttributes attributes = {.override_redirect = True, .background_pixel = color};
    Window w = XCreateWindow(d, root, 0, y, width, 4, 0, CopyFromParent, InputOutput,
                             CopyFromParent, CWOverrideRedirect | CWBackPixel, &attributes);
    XMapRaised(d, w);
}

int main(void) {
    Display *d = XOpenDisplay(NULL);
    if (!d) return 1;
    Window root = DefaultRootWindow(d);
    XWindowAttributes a;
    if (!XGetWindowAttributes(d, root, &a) || a.height < 8 || a.depth != 24) return 2;
    stripe(d, root, 0, a.width, 0x1675e0);
    stripe(d, root, a.height - 4, a.width, 0xff4091);
    XSync(d, False);
    printf("X11-SIZE %d %d\n", a.width, a.height);
    int last_x = -1, last_y = -1;
    unsigned last_mask = 0;
    for (;;) {
        Window parent, child;
        int x, y, wx, wy;
        unsigned mask;
        if (!XQueryPointer(d, root, &parent, &child, &x, &y, &wx, &wy, &mask)) return 3;
        if (x != last_x || y != last_y || mask != last_mask) {
            printf("X11-POINTER %d %d 0x%x\n", x, y, mask);
            fflush(stdout);
            last_x = x;
            last_y = y;
            last_mask = mask;
        }
        usleep(50000);
    }
}
