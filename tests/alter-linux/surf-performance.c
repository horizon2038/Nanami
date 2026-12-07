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
int main(int argc, char **argv) {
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
        for (int i = 0; result == 0 && i < 10; ++i) {
            poll((struct app_pollfd *)0, 0, 100);
            result = await_ping(display, output, "steady");
        }
        /* Leave the browser alive for the independent HTTP/JS observer. */
        poll((struct app_pollfd *)0, 0, 10000);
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
