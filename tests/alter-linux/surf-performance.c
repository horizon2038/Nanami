/* Real GTK Surf window discovery and EWMH ping, not a painted-frame claim. */
#define main desktop_observer_main
#include "desktop-window-observer.c"
#undef main

struct app_class_hint { char *name, *class_name; };
extern int XGetClassHint(AppDisplay *, WindowId, struct app_class_hint *);
extern int fork(void);
extern int execl(const char *, const char *, ...);
extern void _exit(int);
extern int kill(int, int);
extern int waitpid(int, int *, int);
extern int printf(const char *, ...);
extern int prctl(int, ...);
extern long strtol(const char *, char **, int);
extern int XChangeProperty(AppDisplay *, WindowId, unsigned long, unsigned long,
                           int, int, const unsigned char *, int);

static int is_surf(AppDisplay *display, WindowId window) {
    struct app_class_hint hint = {0};
    int matched = XGetClassHint(display, window, &hint) != 0
        && ((hint.name != 0 && equal(hint.name, "surf"))
            || (hint.class_name != 0 && equal(hint.class_name, "Surf")));
    if (hint.name != 0) { XFree(hint.name); }
    if (hint.class_name != 0) { XFree(hint.class_name); }
    return matched;
}
static unsigned long elapsed(const struct app_timespec *start, const struct app_timespec *end) {
    return (end->seconds - start->seconds) * 1000000000UL + end->nanoseconds - start->nanoseconds;
}

/* A title published by the served page is a document/JS endpoint, not paint.
 * Wait on PropertyNotify rather than adding a fixed grace to every sample. */
static int await_title(AppDisplay *display, const char *expected, long timeout_ms) {
    struct app_timespec begin, now;
    if (clock_gettime(1, &begin) != 0) { return 0; }
    watch_window(display, candidate);
    XSync(display, 0);
    struct app_pollfd connection = {XConnectionNumber(display), 1, 0};
    int inspect = 1;
    for (;;) {
        if (inspect) {
            char *title = 0;
            if (XFetchName(display, candidate, &title) != 0 && title != 0) {
                int matched = contains(title, expected);
                XFree(title);
                if (matched) { return 1; }
            }
            inspect = 0;
        }
        if (clock_gettime(1, &now) != 0
            || elapsed(&begin, &now) >= (unsigned long)timeout_ms * 1000000UL) { return 0; }
        if (XPending(display) == 0 && poll(&connection, 1, 1000) < 0) { return 0; }
        while (XPending(display) != 0) {
            union app_event event;
            XNextEvent(display, &event);
            if (event.structure.type == 17 && event.structure.window == candidate) { return 0; }
            if (event.property.type == 28 && event.property.window == candidate) { inspect = 1; }
        }
    }
}

static int navigate(AppDisplay *display, const char *uri) {
    unsigned long go = XInternAtom(display, "_SURF_GO", 1);
    unsigned long utf8 = XInternAtom(display, "UTF8_STRING", 1);
    unsigned long size = length(uri);
    if (go == 0 || utf8 == 0 || size >= 0x7fffffffUL) { return 0; }
    /* Surf getatom requests UTF8_STRING, not XA_STRING. Include the NUL as
     * Surf's own setter does; the browser itself remains completely stock. */
    XChangeProperty(display, candidate, go, utf8, 8,
                    0 /* PropModeReplace */, (const unsigned char *)uri, (int)size + 1);
    XFlush(display);
    return 1;
}

int main(int argc, char **argv) {
    if (argc == 6 || argc > 7) { return 8; }
    long render_grace_ms = 10000;
    if (argc > 3) {
        char *end = 0;
        render_grace_ms = strtol(argv[3], &end, 10);
        if (end == argv[3] || *end != 0 || render_grace_ms < 0 || render_grace_ms > 120000) {
            printf("Invalid render-grace milliseconds\n");
            return 8;
        }
    }
    AppDisplay *display = XOpenDisplay("unix/:0");
    if (display == 0) { return 1; }
    XSetErrorHandler(ignore_destroyed_window);
    WindowId root = XDefaultRootWindow(display);
    observer_root = root;
    XSelectInput(display, root, (1L << 19) | (1L << 22));
    XSync(display, 0);
    int output = open("/tmp/surf-performance.log", 1 | 64 | 512, 0600);
    if (output < 0) { XCloseDisplay(display); return 2; }
    int scoped = argc > 2 && equal(argv[2], "time");
    if (scoped && prctl(15, "nscope.time", 0UL, 0UL, 0UL) != 0) { return 3; }
    struct app_timespec start, now;
    if (clock_gettime(1, &start) != 0) { return 4; }
    int child = fork();
    if (child < 0) { return 5; }
    if (child == 0) {
        execl("/usr/bin/surf", "surf", argc > 1 ? argv[1] : "about:blank", (char *)0);
        _exit(127);
    }
    struct app_pollfd socket = { XConnectionNumber(display), 1, 0 };
    int result = 6;
    while (clock_gettime(1, &now) == 0 && elapsed(&start, &now) < 120000000000UL) {
        if (XPending(display) == 0 && poll(&socket, 1, 1000) < 0) { break; }
        while (XPending(display) != 0) {
            union app_event event;
            XNextEvent(display, &event);
            if (event.structure.type == 16 || event.structure.type == 19 || event.structure.type == 21) {
                WindowId changed = event.structure.window;
                if (is_surf(display, changed)) { candidate = changed; }
            }
        }
        struct app_window_attributes attributes;
        if (candidate == 0 || XGetWindowAttributes(display, candidate, &attributes) == 0
            || attributes.map_state != 2) { continue; }
        clock_gettime(1, &now);
        printf("SURF-WINDOW-NS=%lu\n", elapsed(&start, &now));
        result = await_ping(display, output, "browser");
        clock_gettime(1, &now);
        printf("SURF-FIRST-PING-NS=%lu status=%d\n", elapsed(&start, &now), result);
        if (scoped) {
            static unsigned long packet[1034];
            if (prctl(15, "nscope.stop", 0UL, 0UL, 0UL) == 0
                && prctl(0x4e530001, packet, sizeof(packet), 0UL, 0UL) == sizeof(packet)) {
                int fd = open("/tmp/surf-scope.bin", 1 | 64 | 512, 0600);
                if (fd >= 0) { write(fd, packet, sizeof(packet)); close(fd); }
            }
        }
        if (result == 0 && argc > 4) {
            if (!await_title(display, argv[4], render_grace_ms)) { result = 7; }
            else {
                clock_gettime(1, &now);
                printf("SURF-DOCUMENT-NS=%lu\n", elapsed(&start, &now));
            }
        }
        for (int i = 0; result == 0 && i < 10; ++i) {
            poll((struct app_pollfd *)0, 0, 100);
            result = await_ping(display, output, argc > 4 ? "loaded" : "steady");
        }
        if (result == 0 && argc > 6) {
            struct app_timespec navigation;
            if (clock_gettime(1, &navigation) != 0 || !navigate(display, argv[5])) { result = 9; }
            else if (!await_title(display, argv[6], render_grace_ms)) { result = 17; }
            else {
                clock_gettime(1, &now);
                printf("SURF-HTTPS-NS=%lu\n", elapsed(&navigation, &now));
                result = await_ping(display, output, "https");
            }
        }
        /* Leave the browser alive for the independent HTTP/JS observer. */
        if (argc <= 4) {
            printf("SURF-RENDER-GRACE-MS=%ld\n", render_grace_ms);
            poll((struct app_pollfd *)0, 0, (int)render_grace_ms);
        }
        break;
    }
    kill(child, 15);
    int status;
    waitpid(child, &status, 0);
    close(output);
    XCloseDisplay(display);
    printf("SURF-PERFORMANCE-STATUS=%d\n", result);
    return result;
}
