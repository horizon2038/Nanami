/* Stock-Surf X11 paint gate with optional independent native-display checks.
 * XTest bypasses native input; observation bounds are not hardware latency. */
#define main desktop_observer_main
#include "desktop-window-observer.c"
#undef main
#ifdef NANAMI_LATENCY_SCOPE
#include "latency-scope.h"
#endif

extern int printf(const char *, ...);
extern int fork(void);
extern int execl(const char *, const char *, ...);
extern void _exit(int);
extern int kill(int, int);
extern int waitpid(int, int *, int);
extern void *dlopen(const char *, int);
extern void *dlsym(void *, const char *);
extern int dlclose(void *);
extern unsigned char XKeysymToKeycode(AppDisplay *, unsigned long);
extern int XRaiseWindow(AppDisplay *, WindowId);
extern int XSetInputFocus(AppDisplay *, WindowId, int, unsigned long);
extern int XTranslateCoordinates(AppDisplay *, WindowId, WindowId, int, int, int *, int *, WindowId *);
extern void *XGetImage(AppDisplay *, WindowId, int, int, unsigned int, unsigned int, unsigned long, int);
extern unsigned long XGetPixel(void *, int, int);
extern int XDestroyImage(void *);
struct probe_color { unsigned long pixel; unsigned short red, green, blue; char flags, pad; };
extern int XQueryColors(AppDisplay *, unsigned long, struct probe_color *, int);
struct probe_class { char *name, *class_name; };
extern int XGetClassHint(AppDisplay *, WindowId, struct probe_class *);

static int (*fake_key)(AppDisplay *, unsigned int, int, unsigned long);
static int (*fake_button)(AppDisplay *, unsigned int, int, unsigned long);
static int (*fake_motion)(AppDisplay *, int, int, int, unsigned long);
static unsigned long title_queries, pixel_queries, discovery_visits;
static int host_pixels, native_only_pixels;
static int timing_split, latency, google;
static int timing_valid = 1;
static unsigned long action_injected, action_synced, pixel_query_ns;

static WindowId find_surf(AppDisplay *display, WindowId window, unsigned int depth) {
    ++discovery_visits;
    watch_window(display, window);
    struct probe_class hint = {0};
    int match = XGetClassHint(display, window, &hint) != 0
        && ((hint.name != 0 && equal(hint.name, "surf"))
            || (hint.class_name != 0 && equal(hint.class_name, "Surf")));
    if (hint.name != 0) { XFree(hint.name); }
    if (hint.class_name != 0) { XFree(hint.class_name); }
    if (match) {
        struct app_window_attributes attributes;
        /* GTK also creates an unmapped group leader with the same class. */
        if (XGetWindowAttributes(display, window, &attributes) != 0
            && attributes.map_state == 2 && attributes.width >= 640 && attributes.height >= 400) {
            return window;
        }
    }
    if (depth == 0) { return 0; }
    WindowId root, parent, *children = 0, found = 0;
    unsigned int count = 0;
    if (XQueryTree(display, window, &root, &parent, &children, &count) != 0) {
        for (unsigned int i = 0; i < count && found == 0; ++i) {
            found = find_surf(display, children[i], depth - 1);
        }
    }
    if (children != 0) { XFree(children); }
    return found;
}

static unsigned long stamp(void) {
    struct app_timespec now;
    if (clock_gettime(1, &now) != 0) { return 0; }
    return now.seconds * 1000000000UL + now.nanoseconds;
}

static unsigned long split_interval(unsigned long before, unsigned long after) {
    if (before == 0 || after == 0 || after < before) {
        timing_valid = 0;
        return 0;
    }
    return after - before;
}

static void sync_action(AppDisplay *display) {
    if (timing_split) { action_injected = stamp(); }
    XSync(display, 0);
    if (timing_split) {
        action_synced = stamp();
        (void)split_interval(action_injected, action_synced);
    }
}

#include "surf-host-pixels.h"
#include "surf-wait-policy.h"

static int move_pointer(AppDisplay *display, int x, int y);
#include "surf-google.h"

static int channel(unsigned short actual, unsigned int expected) {
    int difference = (int)actual - (int)(expected * 257);
    if (difference < 0) { difference = -difference; }
    return difference <= 128;
}

static int painted(AppDisplay *display, unsigned long rgb, int navigation, int diagnostic) {
    ++pixel_queries;
    struct app_window_attributes attributes;
    if (XGetWindowAttributes(display, candidate, &attributes) == 0 || attributes.map_state != 2
        || attributes.width < 144 || attributes.height < 144) { return 0; }
    if (google) {
        return attributes.width == 800 && attributes.height == 600 && attributes.depth == 24
            && google_paint(display, navigation);
    }
    void *image = XGetImage(display, candidate, 16, 16, 128, 128, ~0UL, 2);
    if (image == 0) { return 0; }
    struct probe_color colors[4] = {0};
    for (int i = 0; i < 4; ++i) {
        colors[i].pixel = XGetPixel(image, 16 + (i % 2) * 80, 16 + (i / 2) * 80);
    }
    int result = XQueryColors(display, attributes.colormap, colors, 4) != 0;
    if (diagnostic) {
        printf("SURF-PIXEL-DIAG window=%lx size=%dx%d map=%d expected=%06lx query=%d actual=%04x,%04x,%04x\n",
            candidate, attributes.width, attributes.height, attributes.map_state, rgb, result,
            colors[0].red, colors[0].green, colors[0].blue);
    }
    for (int i = 0; i < 4; ++i) {
        result &= channel(colors[i].red, (rgb >> 16) & 255)
            && channel(colors[i].green, (rgb >> 8) & 255) && channel(colors[i].blue, rgb & 255);
    }
    XDestroyImage(image);
    if (latency && result) {
        // The latency fixture has black text on a white background alongside
        // the SVG. A page title or an empty image placeholder cannot pass.
        image = XGetImage(display, candidate, 176, 32, 160, 36, ~0UL, 2);
        if (image == 0) { return 0; }
        unsigned int dark = 0, light = 0;
        for (int y = 0; y < 36; ++y) {
            for (int x = 0; x < 160; ++x) {
                unsigned long pixel = XGetPixel(image, x, y) & 0xffffff;
                dark += pixel == 0;
                light += pixel == 0xffffff;
            }
        }
        result = dark >= 32 && light >= 512;
        XDestroyImage(image);
    }
    return result;
}

static int checked_paint(AppDisplay *display, unsigned long rgb, int navigation, int diagnostic) {
    if (!timing_split) { return painted(display, rgb, navigation, diagnostic); }
    unsigned long before = stamp();
    int result = painted(display, rgb, navigation, diagnostic);
    pixel_query_ns += split_interval(before, stamp());
    return result;
}

static int await_stage(AppDisplay *display, const char *title, unsigned long rgb,
    const char *stage, unsigned long begin) {
    unsigned long deadline = stamp() + 90000000000UL;
    struct app_pollfd socket = {XConnectionNumber(display), 1, 0};
    char last_title[256] = {0};
    unsigned long previous_titles = title_queries, previous_pixels = pixel_queries;
    unsigned long first_title = 0, title_query_ns = 0, poll_title_ns = 0, poll_paint_ns = 0;
    unsigned long title_timeouts = 0, paint_timeouts = 0;
    pixel_query_ns = 0;
    int refresh = 1, match = 0, native_confirmed = 0;
    int navigation = equal(stage, "navigation");
    int clear_navigation_hover = navigation;
    while (stamp() < deadline) {
        while (XPending(display) != 0) {
            union app_event event;
            XNextEvent(display, &event);
            if (event.structure.type == 17 && event.structure.window == candidate) { return 0; }
            if (event.property.type == 28 && event.property.window == candidate
                && event.property.atom == 39) { refresh = 1; }
        }
        if (refresh) {
            char *actual = 0;
            match = 0;
            ++title_queries;
            unsigned long query_begin = 0;
            if (timing_split) { query_begin = stamp(); }
            if (XFetchName(display, candidate, &actual) != 0 && actual != 0) {
                /* Stock Surf prepends indicators; require the exact page-title suffix. */
                match = title_ends_with(actual, title);
            }
            if (actual != 0) {
                unsigned int i = 0;
                while (actual[i] != 0 && i < sizeof(last_title) - 1) { last_title[i] = actual[i]; ++i; }
                last_title[i] = 0;
                XFree(actual);
            }
            if (timing_split) {
                unsigned long now = stamp();
                title_query_ns += split_interval(query_begin, now);
                if (match && first_title == 0) { first_title = now; }
            }
            refresh = 0;
        }
        // A diagnostic-only mode removes XGetImage polling while retaining the
        // independent full native marker gate and exact page-title check.
        // Navigation can hide the title behind the hovered URI: confirm the
        // destination on the native display BEFORE clearing that hover.
        if (native_only_pixels && !native_confirmed && (match || clear_navigation_hover)) {
            if (!surf_host_pixel_ack(stage, rgb)) {
                printf("SURF-HOST-PIXELS stage=%s status=fail\n", stage);
                return 0;
            }
            native_confirmed = 1;
        }
        if (!match && clear_navigation_hover && (native_confirmed || checked_paint(display, rgb, navigation, 0))) {
            // Surf's hovered URI hides WM_NAME even after a successful load.
            // Move only after destination pixels prove the click completed.
            if (!move_pointer(display, 550, 240)) { return 0; }
            XFlush(display);
            clear_navigation_hover = 0;
            refresh = 1;
            continue;
        }
        if (match && (native_confirmed || checked_paint(display, rgb, navigation, 0))) {
            unsigned long painted_at = stamp();
            if (native_only_pixels) {
                printf("SURF-INTERACTIVE stage=%s native-pixels=pass elapsed-ns=%lu\n", stage, painted_at - begin);
            } else {
                printf("SURF-INTERACTIVE stage=%s x11-pixels=pass elapsed-ns=%lu\n", stage, painted_at - begin);
            }
            if (host_pixels) {
                if (!native_confirmed && !surf_host_pixel_ack(stage, rgb)) {
                    printf("SURF-HOST-PIXELS stage=%s status=fail\n", stage);
                    return 0;
                }
                if (native_only_pixels) {
                    printf("SURF-HOST-PIXELS stage=%s status=pass native-confirmed-ns=%lu ack-ns=%lu\n",
                        stage, painted_at, stamp());
                } else {
                    printf("SURF-HOST-PIXELS stage=%s status=pass x11-painted-ns=%lu ack-ns=%lu\n",
                        stage, painted_at, stamp());
                }
            }
            printf("SURF-OBSERVATION stage=%s title-queries=%lu pixel-queries=%lu\n", stage,
                title_queries - previous_titles, pixel_queries - previous_pixels);
            if (timing_split) {
                unsigned long injected_ns = 0, synced_ns = 0, title_ns = 0;
                if (action_injected >= begin) { injected_ns = split_interval(begin, action_injected); }
                if (action_synced >= action_injected && action_injected >= begin) {
                    synced_ns = split_interval(action_injected, action_synced);
                }
                if (first_title >= begin) { title_ns = split_interval(begin, first_title); }
                printf("SURF-TIMING-SPLIT stage=%s valid=%d inject-ns=%lu sync-ns=%lu first-title-ns=%lu "
                    "title-query-ns=%lu pixel-query-ns=%lu poll-title-ns=%lu poll-paint-ns=%lu "
                    "title-timeouts=%lu paint-timeouts=%lu\n", stage, timing_valid, injected_ns, synced_ns, title_ns,
                    title_query_ns, pixel_query_ns, poll_title_ns, poll_paint_ns, title_timeouts, paint_timeouts);
            }
            if (native_only_pixels && pixel_queries != previous_pixels) { return 0; }
            return 1;
        }
        // Xlib may have queued a title event during a synchronous query.
        if (XPending(display) != 0) { continue; }
        // A matching title can precede paint. A hovered navigation URI also
        // hides WM_NAME changes until destination paint permits pointer leave.
        // Both states need bounded paint polling, never a 1s property wait.
        int paint_wait = surf_waiting_for_paint(match, clear_navigation_hover);
        unsigned long poll_begin = 0;
        if (timing_split) { poll_begin = stamp(); }
        int ready = poll(&socket, 1, paint_wait ? 20 : 1000);
        if (timing_split) {
            unsigned long waited = split_interval(poll_begin, stamp());
            if (paint_wait) {
                poll_paint_ns += waited;
                if (ready == 0) { ++paint_timeouts; }
            } else {
                poll_title_ns += waited;
                if (ready == 0) { ++title_timeouts; }
            }
        }
        if (ready < 0) { return 0; }
        if (ready == 0 && !paint_wait) { refresh = 1; }
    }
    printf("SURF-INTERACTIVE-FAIL stage=%s expected-title=%s actual-title=%s\n", stage, title, last_title);
    (void)checked_paint(display, rgb, navigation, 1);
    return 0;
}

static int key(AppDisplay *display, unsigned long symbol) {
    unsigned int code = XKeysymToKeycode(display, symbol);
    return code != 0 && fake_key(display, code, 1, 0) != 0 && fake_key(display, code, 0, 0) != 0;
}

static int move_pointer(AppDisplay *display, int x, int y) {
    WindowId child;
    int root_x, root_y;
    if (XTranslateCoordinates(display, candidate, observer_root, x, y, &root_x, &root_y, &child) == 0) { return 0; }
    return fake_motion(display, -1, root_x, root_y, 0) != 0;
}

static int click(AppDisplay *display, int x, int y) {
    return move_pointer(display, x, y)
        && fake_button(display, 1, 1, 0) != 0 && fake_button(display, 1, 0, 0) != 0;
}

/* Address the painted client even if focus has moved to another window.
 * Check the exact process started by this observer, including its exit status. */
static int close_surf(AppDisplay *display, int child) {
    int status = -1;
    const int nohang = 1; /* Linux WNOHANG. */
    if (waitpid(child, &status, nohang) != 0) { return 0; }
    union app_event request = {0};
    request.client.type = 33; /* ClientMessage. */
    request.client.display = display;
    request.client.window = candidate;
    request.client.message_type = XInternAtom(display, "WM_PROTOCOLS", 0);
    request.client.format = 32;
    request.client.data[0] = XInternAtom(display, "WM_DELETE_WINDOW", 0);
    if (!XSendEvent(display, candidate, 0, 0, &request)) { return 0; }
    XFlush(display);
    for (int i = 0; i < 600; ++i) {
        int result = waitpid(child, &status, nohang);
        if (result == child) {
            printf("SURF-CHILD-PID=%d SURF-CHILD-STATUS=%d\n", child, status);
            return status == 0;
        }
        if (result < 0 || poll(0, 0, 50) < 0) { return 0; }
    }
    printf("SURF-CLOSE-TIMEOUT pid=%d\n", child);
    return 0;
}

int main(int argc, char **argv) {
    if (argc != 2 && argc != 3) { return 2; }
    native_only_pixels = argc == 3 && equal(argv[2], "--native-pixels-only");
    google = argc == 3 && equal(argv[2], "--google");
    if (google && !equal(argv[1], GOOGLE_HOME)) { return 2; }
    int close_after = argc == 3 && equal(argv[2], "--latency-close");
    latency = google || close_after || (argc == 3 && equal(argv[2], "--latency"));
    timing_split = argc == 3 && equal(argv[2], "--timing-split");
    int repeat_input = argc == 3 && equal(argv[2], "--repeat-input");
    char repeat_url[1024];
    if (repeat_input) {
        if (contains(argv[1], "#")) { return 2; }
        int size = snprintf(repeat_url, sizeof(repeat_url), "%s#repeat-input", argv[1]);
        if (size < 0 || (unsigned long)size >= sizeof(repeat_url)) { return 2; }
    }
    host_pixels = native_only_pixels || (argc == 3 && equal(argv[2], "--host-pixels"));
    if (argc == 3 && !host_pixels && !timing_split && !latency && !repeat_input) { return 2; }
    void *extension = dlopen("libXtst.so.6", 2);
    if (extension == 0) { printf("SURF-INTERACTIVE-FAIL missing-XTest-library\n"); return 3; }
    fake_key = (int (*)(AppDisplay *, unsigned int, int, unsigned long))dlsym(extension, "XTestFakeKeyEvent");
    fake_button = (int (*)(AppDisplay *, unsigned int, int, unsigned long))dlsym(extension, "XTestFakeButtonEvent");
    fake_motion = (int (*)(AppDisplay *, int, int, int, unsigned long))dlsym(extension, "XTestFakeMotionEvent");
    int (*query)(AppDisplay *, int *, int *, int *, int *) =
        (int (*)(AppDisplay *, int *, int *, int *, int *))dlsym(extension, "XTestQueryExtension");
    AppDisplay *display = XOpenDisplay("unix/:0");
    int event, error, major, minor;
    if (display == 0 || fake_key == 0 || fake_button == 0 || fake_motion == 0 || query == 0
        || query(display, &event, &error, &major, &minor) == 0) { return 4; }
    XSetErrorHandler(ignore_destroyed_window);
    observer_root = XDefaultRootWindow(display);
    // Subscribe before launching, and reject an already-running visible Surf.
    if (find_surf(display, observer_root, 5) != 0) { return 6; }
    XSync(display, 0);
#ifdef NANAMI_LATENCY_SCOPE
    if (latency && !latency_scope_start()) { return 7; }
#endif
    unsigned long begin = stamp();
    int child = fork();
    if (child < 0) { return 5; }
    if (child == 0) {
        execl("/usr/bin/surf", "surf", repeat_input ? repeat_url : argv[1], (char *)0);
        _exit(127);
    }
    struct app_pollfd socket = {XConnectionNumber(display), 1, 0};
    unsigned long deadline = begin + 90000000000UL;
    while (candidate == 0 && stamp() < deadline) {
        while (candidate == 0 && XPending(display) != 0) {
            union app_event event;
            XNextEvent(display, &event);
            WindowId changed = 0;
            switch (event.structure.type) {
                case 16: // CreateNotify.
                case 19: // MapNotify.
                case 21: // ReparentNotify.
                    changed = event.structure.window;
                    break;
                case 28: // WM_CLASS can be set after CreateNotify.
                    if (event.property.atom == 67 || event.property.atom == 39) {
                        changed = event.property.window;
                    }
                    break;
                default:
                    break;
            }
            if (changed != 0) { candidate = find_surf(display, changed, 1); }
        }
        if (candidate != 0) { break; }
        int ready = poll(&socket, 1, 1000);
        if (ready < 0) { break; }
        // Bounded fallback covers subscription/reparent races, not a busy poll.
        if (ready == 0) { candidate = find_surf(display, observer_root, 5); }
    }
    int passed = candidate != 0;
    unsigned long mapped = stamp(), responsive = 0, roundtrip = 0;
    if (passed && latency) {
        int status = measure_ping(display, &roundtrip);
        responsive = stamp();
        passed = status == 0 && begin != 0 && mapped >= begin && responsive >= mapped;
        if (!passed) { printf("SURF-PING-FAIL status=%d\n", status); }
    }
    printf("SURF-OBSERVATION discovery-visits=%lu window=%lx\n", discovery_visits, candidate);
    if (passed) {
        XSelectInput(display, candidate, (1L << 17) | (1L << 22));
        if (google) { printf("SURF-PAGE google-home-to-images-en\n"); }
        passed = google
            ? await_stage(display, ":T | Google", 0, "first-paint", begin)
            : await_stage(display, "Nanami-Interactive-Ready", 0x1256a1, "first-paint", begin);
    }
    if (passed && latency) {
        printf("SURF-STARTUP mapped-ns=%lu responsive-ns=%lu ping-roundtrip-ns=%lu\n",
            mapped - begin, responsive - begin, roundtrip);
    }
    if (passed) {
        XRaiseWindow(display, candidate);
        XSetInputFocus(display, candidate, 2, 0);
    }
    if (passed && !latency) {
        begin = stamp();
        passed = click(display, 320, 48);
        sync_action(display);
        if (passed) { passed = await_stage(display, "Nanami-Focus", 0x237ca3, "focus", begin); }
        for (int round = 0; passed && round < (repeat_input ? 12 : 1); ++round) {
            char title[48] = "Nanami-Input-nanami", stage[24] = "input";
            unsigned long color = 0x3a9c57;
            if (repeat_input) {
                snprintf(title, sizeof(title), "Nanami-Round-%02d", round);
                snprintf(stage, sizeof(stage), "input-%02d", round);
                if (round % 2 == 0) { color = 0x4d805f; }
            }
            begin = stamp();
            const char *text = "nanami";
            for (unsigned int i = 0; passed && text[i] != 0; ++i) { passed = key(display, text[i]); }
            sync_action(display);
            if (passed) { passed = await_stage(display, title, color, stage, begin); }
        }
    }
    if (passed && !latency) {
        begin = stamp(); passed = click(display, 320, 110); sync_action(display);
        if (passed) { passed = await_stage(display, "Nanami-Click", 0xb53f6a, "click", begin); }
    }
    if (passed && !latency) {
        begin = stamp(); passed = click(display, 550, 240) && key(display, 0xff56); sync_action(display);
        if (passed) { passed = await_stage(display, "Nanami-Scroll", 0xbe8c19, "scroll", begin); }
    }
    if (passed && !latency) {
        begin = stamp();
        passed = key(display, 0xff55);
        sync_action(display);
        if (passed) { passed = await_stage(display, "Nanami-Top", 0x1256a1, "top", begin); }
    }
    if (passed) {
        /* Do not race GTK/WebKit's asynchronous click with a pointer leave.
         * await_stage clears hover only after the destination has painted. */
        if (google) { passed = await_images_link(display, begin); }
        if (passed) {
            begin = stamp();
            passed = google ? click(display, IMAGES_X, IMAGES_Y) : click(display, 320, 165);
            sync_action(display);
        }
        if (passed) {
            passed = google
                ? await_stage(display, ":T | Google Images", 0, "navigation", begin)
                : await_stage(display, "Nanami-Navigation", 0x6d46a5, "navigation", begin);
        }
    }
#ifdef NANAMI_LATENCY_SCOPE
    if (latency) {
        unsigned long epoch = latency_scope_stop();
        printf("SURF-SCOPE epoch=%lu\n", epoch);
        if (!epoch) { passed = 0; }
    }
#endif
    /* Leave other modes and failed paint checks open for VM screenshots. */
    if (passed && close_after) { passed = close_surf(display, child); }
    XCloseDisplay(display);
    dlclose(extension);
    printf("SURF-INTERACTIVE-STATUS=%d\n", !passed);
    return !passed;
}
