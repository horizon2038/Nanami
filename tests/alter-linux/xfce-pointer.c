/* Visual and input probe for a disposable Xfce desktop. Move the pointer
 * through Honoka, not XTest. Close with Ctrl+C to remove the two stripes. */
#include <X11/Xlib.h>
#include <stdio.h>
#include <string.h>
#include <unistd.h>

static void stripe(Display *d, Window root, int y, unsigned width, unsigned long color) {
    XSetWindowAttributes attributes = {.override_redirect = True, .background_pixel = color};
    Window w = XCreateWindow(d, root, 0, y, width, 4, 0, CopyFromParent, InputOutput,
                             CopyFromParent, CWOverrideRedirect | CWBackPixel, &attributes);
    XMapRaised(d, w);
}

/* QueryPointer can miss an entire drag if Xorg is busy. Select the actual
 * X events on a small transparent input target below the browser window. */
static void drag_target(Display *d, Window root) {
    XSetWindowAttributes attributes = {
        .override_redirect = True,
        .event_mask = ButtonPressMask | Button1MotionMask | ButtonReleaseMask
    };
    Window w = XCreateWindow(d, root, 880, 820, 80, 80, 0, 0, InputOnly,
                             CopyFromParent, CWOverrideRedirect | CWEventMask, &attributes);
    XMapRaised(d, w);
}

static void report_events(Display *d) {
    while (XPending(d)) {
        XEvent e;
        XNextEvent(d, &e);
        if (e.type == ButtonPress || e.type == ButtonRelease) {
            printf("X11-BUTTON %s %u %d %d 0x%x\n",
                   e.type == ButtonPress ? "press" : "release", e.xbutton.button,
                   e.xbutton.x_root, e.xbutton.y_root, e.xbutton.state);
        } else if (e.type == MotionNotify) {
            printf("X11-DRAG %d %d 0x%x\n", e.xmotion.x_root, e.xmotion.y_root, e.xmotion.state);
        }
    }
}

int main(int argc, char **argv) {
    int drag = argc == 2 && strcmp(argv[1], "--drag") == 0;
    if (argc != 1 && !drag) return 4;
    Display *d = XOpenDisplay(NULL);
    if (!d) return 1;
    Window root = DefaultRootWindow(d);
    XWindowAttributes a;
    if (!XGetWindowAttributes(d, root, &a) || a.height < 8 || a.depth != 24) return 2;
    if (drag && (a.width < 960 || a.height < 900)) return 2;
    stripe(d, root, 0, a.width, 0x1675e0);
    stripe(d, root, a.height - 4, a.width, 0xff4091);
    if (drag) drag_target(d, root);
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
            last_x = x;
            last_y = y;
            last_mask = mask;
        }
        if (drag) report_events(d);
        fflush(stdout);
        usleep(50000);
    }
}
