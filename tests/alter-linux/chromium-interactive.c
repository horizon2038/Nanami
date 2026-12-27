/* Inspect a stock Chromium window on the local surf-latency.html fixture.
 * No browser switches are added here. Use a disposable, single-window profile.
 * XTest exercises X11 input and does not test Honoka pointer delivery. */
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <X11/extensions/XTest.h>
#include <stdio.h>
#include <string.h>
#include <strings.h>
#include <time.h>
#include <unistd.h>

static int ignore_gone_window(Display *display, XErrorEvent *event) {
    (void)display;
    if (event->error_code == BadWindow || event->error_code == BadDrawable) return 0;
    fprintf(stderr, "X error %u on request %u\n", event->error_code, event->request_code);
    _exit(2);
}

static Window find_window(Display *d, Window parent, Atom title, const char *stage, int depth) {
    Window root, owner, *children, found = None;
    unsigned count;
    if (!depth || !XQueryTree(d, parent, &root, &owner, &children, &count)) return None;
    for (unsigned i = 0; i < count && found == None; i++) {
        Window child = children[i];
        unsigned char *name = NULL;
        Atom type;
        int format;
        unsigned long count_bytes, left;
        if (XGetWindowProperty(d, child, title, 0, 256, False, AnyPropertyType,
                               &type, &format, &count_bytes, &left, &name) == Success &&
            format == 8 && name && strstr((char *)name, stage)) {
            XClassHint hint = {0};
            if (XGetClassHint(d, child, &hint)) {
                if (hint.res_class && !strcasecmp(hint.res_class, "Chromium")) found = child;
                XFree(hint.res_name);
                XFree(hint.res_class);
            }
        }
        if (name) XFree(name);
        if (found == None) found = find_window(d, child, title, stage, depth - 1);
    }
    if (children) XFree(children);
    return found;
}

/* Find the fixture's 128px square in the visible X screen. The web content
 * starts below a variable number of browser toolbars. */
static int square(Display *d, Window window, unsigned long rgb, int *x, int *y) {
    Window child;
    XWindowAttributes a;
    int left, top;
    if (!XGetWindowAttributes(d, window, &a) || a.map_state != IsViewable ||
        !XTranslateCoordinates(d, window, a.root, 0, 0, &left, &top, &child) ||
        left < 0 || top < 0 || a.width < 360 || a.height < 260 ||
        left + 200 > WidthOfScreen(a.screen) || top + a.height > HeightOfScreen(a.screen))
        return 0;
    XImage *image = XGetImage(d, a.root, left, top, 200, a.height, AllPlanes, ZPixmap);
    if (!image) return 0;
    int found = 0;
    for (int row = 0; row + 160 < a.height; row++) {
        if ((XGetPixel(image, 80, row) & 0xffffff) != rgb) continue;
        if ((XGetPixel(image, 24, row + 8) & 0xffffff) != rgb ||
            (XGetPixel(image, 135, row + 120) & 0xffffff) != rgb) continue;
        /* Link at (200, 150) in the document. Image top is at y = 16. */
        *x = left + 254;
        *y = top + row + 142;
        found = 1;
        break;
    }
    XDestroyImage(image);
    return found;
}

int main(void) {
    Display *d = XOpenDisplay(NULL);
    if (!d) return 1;
    XSetErrorHandler(ignore_gone_window);
    const char *stages[] = {"Nanami-Interactive-Ready", "Nanami-Navigation"};
    const unsigned long colors[] = {0x1256a1, 0x6d46a5};
    Window root = DefaultRootWindow(d), window = None;
    Atom title = XInternAtom(d, "_NET_WM_NAME", False);
    for (int page = 0; page < 2; page++) {
        int x = 0, y = 0;
        struct timespec start, now;
        clock_gettime(CLOCK_MONOTONIC, &start);
        for (;;) {
            Window candidate = find_window(d, root, title, stages[page], 5);
            if (candidate != None && (!page || candidate == window) &&
                square(d, candidate, colors[page], &x, &y)) {
                window = candidate;
                break;
            }
            clock_gettime(CLOCK_MONOTONIC, &now);
            if (now.tv_sec - start.tv_sec >= 45) {
                fprintf(stderr, "Timed out waiting for %s (window=%lu)\n", stages[page], candidate);
                return 3;
            }
            usleep(150000);
        }
        printf("Chromium painted %s 0x%06lx\n", stages[page], colors[page]);
        fflush(stdout);
        if (page) break;
        XSetInputFocus(d, window, RevertToParent, CurrentTime);
        if (!XTestFakeMotionEvent(d, DefaultScreen(d), x, y, 0) ||
            !XTestFakeButtonEvent(d, 1, True, 0) ||
            !XTestFakeButtonEvent(d, 1, False, 0)) return 4;
        XSync(d, False);
    }
    XEvent close = {0};
    close.xclient.type = ClientMessage;
    close.xclient.window = window;
    close.xclient.message_type = XInternAtom(d, "WM_PROTOCOLS", False);
    close.xclient.format = 32;
    close.xclient.data.l[0] = XInternAtom(d, "WM_DELETE_WINDOW", False);
    close.xclient.data.l[1] = CurrentTime;
    if (!XSendEvent(d, window, False, NoEventMask, &close)) return 5;
    XCloseDisplay(d);
    puts("CHROMIUM-INTERACTIVE-PASS");
    return 0;
}
