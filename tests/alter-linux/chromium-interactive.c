/* Inspect Chromium or Surf on /latency or /workers.
 * No browser switches are added here. Use a disposable, single-window profile.
 * Use --external-pointer or --surf-address to feed input through Honoka. */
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

static Window find_window(Display *d, Window parent, Atom title, const char *app,
                          const char *stage, int depth) {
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
                if (hint.res_class && !strcasecmp(hint.res_class, app)) found = child;
                XFree(hint.res_name);
                XFree(hint.res_class);
            }
        }
        if (name) XFree(name);
        if (found == None) found = find_window(d, child, title, app, stage, depth - 1);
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
        left + 320 >= WidthOfScreen(a.screen) || top + a.height > HeightOfScreen(a.screen))
        return 0;
    XImage *image = XGetImage(d, a.root, left, top, 200, a.height, AllPlanes, ZPixmap);
    if (!image) return 0;
    int found = 0;
    for (int row = 0; row + 160 < a.height; row++) {
        if ((XGetPixel(image, 80, row) & 0xffffff) != rgb) continue;
        if ((XGetPixel(image, 24, row + 8) & 0xffffff) != rgb ||
            (XGetPixel(image, 135, row + 120) & 0xffffff) != rgb) continue;
        /* The center of the link is (320, 166). The image starts at y = 16. */
        *x = left + 320;
        *y = top + row + 150;
        found = 1;
        break;
    }
    XDestroyImage(image);
    return found;
}

/* XSync alone cannot tell us when Chromium has processed the motion.
 * Check the fixture's hover background below the text before clicking. */
static int link_hovered(Display *d, Window root, int x, int y) {
    Window screen, child;
    int rx, ry, wx, wy;
    unsigned int buttons;
    if (!XQueryPointer(d, root, &screen, &child, &rx, &ry, &wx, &wy, &buttons) ||
        rx != x || ry != y || (buttons & Button1Mask)) return 0;
    XImage *image = XGetImage(d, root, x, y + 10, 1, 1, AllPlanes, ZPixmap);
    if (!image) return 0;
    int hovered = (XGetPixel(image, 0, 0) & 0xffffff) == 0xffd580;
    XDestroyImage(image);
    return hovered;
}

/* After the final scroll in surf-workers.html, tiles 3 and 4 are visible
 * in both browsers. Read the screen to catch a blank or obscured page,
 * even when the JS completion callback and the window title succeeded. */
static int worker_tiles(Display *d, Window w) {
    Window child;
    XWindowAttributes a;
    int x, y;
    if (!XGetWindowAttributes(d, w, &a) || a.map_state != IsViewable ||
        a.width < 700 || a.height < 500 ||
        !XTranslateCoordinates(d, w, a.root, a.width / 2 - 130, 0, &x, &y, &child) ||
        x < 0 || x >= WidthOfScreen(a.screen) || y < 0 || y + a.height > HeightOfScreen(a.screen))
        return 0;
    XImage *image = XGetImage(d, a.root, x, y, 1, a.height, AllPlanes, ZPixmap);
    if (!image) return 0;
    int third = 0, fourth = 0;
    for (int row = 0; row < a.height; ++row) {
        unsigned long color = XGetPixel(image, 0, row) & 0xffffff;
        if (color == 0xcddf68) ++third;
        if (third >= 80 && color == 0x9fdf68) ++fourth;
    }
    XDestroyImage(image);
    return fourth >= 80;
}

static int close_window(Display *d, Window window) {
    XEvent close = {0};
    close.xclient.type = ClientMessage;
    close.xclient.window = window;
    close.xclient.message_type = XInternAtom(d, "WM_PROTOCOLS", False);
    close.xclient.format = 32;
    close.xclient.data.l[0] = XInternAtom(d, "WM_DELETE_WINDOW", False);
    close.xclient.data.l[1] = CurrentTime;
    return XSendEvent(d, window, False, NoEventMask, &close);
}

static int workers(Display *d, const char *app) {
    Window root = DefaultRootWindow(d);
    Atom title = XInternAtom(d, "_NET_WM_NAME", False);
    for (int i = 0; i < 240; ++i) {
        Window w = find_window(d, root, title, app, "Workers complete", 5);
        if (w != None && worker_tiles(d, w)) {
            if (!close_window(d, w)) return 5;
            puts("WORKERS-X11-PASS");
            return 0;
        }
        if (find_window(d, root, title, app, "Workers failed", 5)) {
            fprintf(stderr, "%s reported a worker failure\n", app);
            return 6;
        }
        usleep(500000);
    }
    fprintf(stderr, "Timed out waiting for %s to paint the worker tiles\n", app);
    return 3;
}

enum input { XTEST_CLICK, NATIVE_CLICK, SURF_ADDRESS };

static int navigation(Display *d, enum input input) {
    const char *app = input == SURF_ADDRESS ? "Surf" : "Chromium";
    const char *stages[] = {"Nanami-Interactive-Ready", "Nanami-Navigation"};
    const unsigned long colors[] = {0x1256a1, 0x6d46a5};
    Window root = DefaultRootWindow(d), window = None;
    Atom title = XInternAtom(d, "_NET_WM_NAME", False);
    for (int page = 0; page < 2; page++) {
        int x = 0, y = 0, pointer_x = -1, pointer_y = -1;
        Window pointed = None;
        struct timespec start, now;
        clock_gettime(CLOCK_MONOTONIC, &start);
        for (;;) {
            Window candidate = find_window(d, root, title, app, stages[page], 5);
            if (candidate != None && (!page || candidate == window) &&
                square(d, candidate, colors[page], &x, &y)) {
                if (page) break;
                if (input == SURF_ADDRESS) {
                    /* The operator opens dmenu with Ctrl+G and types the URL.
                     * Require the second page to paint in the same window. */
                    window = candidate;
                    break;
                }
                if (pointed != candidate || pointer_x != x || pointer_y != y) {
                    if (input == XTEST_CLICK) {
                        XSetInputFocus(d, candidate, RevertToParent, CurrentTime);
                        if (!XTestFakeMotionEvent(d, DefaultScreen(d), x, y, 0)) return 4;
                        XSync(d, False);
                    }
                    pointed = candidate;
                    pointer_x = x;
                    pointer_y = y;
                    printf("Chromium link target %d %d\n", x, y);
                    fflush(stdout);
                } else if (link_hovered(d, root, x, y)) {
                    window = candidate;
                    break;
                }
            }
            clock_gettime(CLOCK_MONOTONIC, &now);
            if (now.tv_sec - start.tv_sec >= 45) {
                fprintf(stderr, "Timed out waiting for %s (window=%lu)\n",
                        pointed ? "link hover" : stages[page], candidate);
                return 3;
            }
            usleep(150000);
        }
        printf("%s painted %s 0x%06lx\n", app, stages[page], colors[page]);
        fflush(stdout);
        if (page) break;
        if (input != XTEST_CLICK) continue;
        if (!XTestFakeButtonEvent(d, 1, True, 0) ||
            !XTestFakeButtonEvent(d, 1, False, 0)) return 4;
        XSync(d, False);
    }
    if (!close_window(d, window)) return 5;
    puts(input == SURF_ADDRESS ? "SURF-ADDRESS-PASS" : "CHROMIUM-INTERACTIVE-PASS");
    return 0;
}

int main(int argc, char **argv) {
    enum input input = XTEST_CLICK;
    if (argc == 2 && !strcmp(argv[1], "--external-pointer")) input = NATIVE_CLICK;
    else if (argc == 2 && !strcmp(argv[1], "--surf-address")) input = SURF_ADDRESS;
    else if (argc != 1 && (argc != 3 || strcmp(argv[1], "--workers") ||
        (strcasecmp(argv[2], "Chromium") && strcasecmp(argv[2], "surf")))) {
        fprintf(stderr, "usage: %s [--external-pointer | --surf-address | --workers Chromium|surf]\n", argv[0]);
        return 2;
    }
    Display *d = XOpenDisplay(NULL);
    if (!d) return 1;
    XSetErrorHandler(ignore_gone_window);
    int result = argc == 3 ? workers(d, argv[2]) : navigation(d, input);
    XCloseDisplay(d);
    return result;
}
