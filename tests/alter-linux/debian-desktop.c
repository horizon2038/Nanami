/* Test-only Xfce/Xlib client: real input, pthread spawn and a terminal shell. */
typedef struct _XDisplay Display;
typedef unsigned long Window;
typedef unsigned long Atom;
struct key_event {
    int type;
    unsigned long serial;
    int send_event;
    Display *display;
    Window window, root, subwindow;
    unsigned long time;
    int x, y, x_root, y_root;
    unsigned int state, keycode;
    int same_screen;
};
struct client_message {
    int type;
    unsigned long serial;
    int send_event;
    Display *display;
    Window window;
    Atom message_type;
    int format;
    long data[5];
};
union event { long pad[24]; struct key_event key; struct client_message message; };
extern int XSendEvent(Display *, Window, int, long, union event *);
extern Display *XOpenDisplay(const char *);
extern Window XDefaultRootWindow(Display *);
extern Atom XInternAtom(Display *, const char *, int);
extern int XGetWindowProperty(Display *, Window, Atom, long, long, int, Atom,
                              Atom *, int *, unsigned long *, unsigned long *, unsigned char **);
extern int XFree(void *);
extern Window XCreateSimpleWindow(Display *, Window, int, int, unsigned int,
                                 unsigned int, unsigned int, unsigned long, unsigned long);
extern int XStoreName(Display *, Window, const char *);
extern int XSelectInput(Display *, Window, long);
extern int XMapWindow(Display *, Window);
extern int XSetInputFocus(Display *, Window, int, unsigned long);
extern int XTranslateCoordinates(Display *, Window, Window, int, int, int *, int *, Window *);
extern int XNextEvent(Display *, union event *);
extern int XLookupString(struct key_event *, char *, int, unsigned long *, void *);
extern int XSync(Display *, int);
extern int XGetGeometry(Display *, Window, Window *, int *, int *, unsigned int *,
                        unsigned int *, unsigned int *, unsigned int *);
extern int strcmp(const char *, const char *);
extern int open(const char *, int, ...);
extern long write(int, const void *, unsigned long);
extern int close(int);
extern int usleep(unsigned int);
extern int pthread_create(unsigned long *, const void *, void *(*)(void *), void *);
extern int pthread_join(unsigned long, void **);
extern int posix_spawn(int *, const char *, const void *, const void *, char *const [], char *const []);
extern int waitpid(int, int *, int);
extern int printf(const char *, ...);
extern long syscall(long, ...);
extern int inotify_init1(int);
extern int inotify_add_watch(int, const char *, unsigned int);
extern long read(int, void *, unsigned long);
extern int rename(const char *, const char *);
extern int unlink(const char *);
extern int fork(void);
extern int vfork(void) __attribute__((returns_twice));
extern int execve(const char *, char *const [], char *const []);
extern void *mmap(void *, unsigned long, int, int, int, long);
extern int munmap(void *, unsigned long);
extern void _exit(int);
extern int poll(void *, unsigned long, int);
extern int waitid(int, unsigned int, void *, int);
extern int fallocate(int, int, long, long);
extern int ftruncate(int, long);
extern int fstat(int, void *);
extern int fstatfs(int, void *);
extern long lseek(int, long, int);
extern long pread(int, void *, unsigned long, long);
extern int socketpair(int, int, int, int *);
extern int pipe(int *);
extern int dup2(int, int);
extern int select(int, void *, void *, void *, void *);
extern int clock_gettime(int, void *);
extern char **environ;
extern void *g_settings_new(const char *);
extern int g_settings_set_boolean(void *, const char *, int);
extern int g_settings_get_boolean(void *, const char *);
extern void g_settings_reset(void *, const char *);
extern void g_settings_sync(void);
static int save(const char *, const char *, unsigned long);

static unsigned long monotonic_us(void) {
    long time[2];
    if (clock_gettime(1, time) != 0) {
        return 0;
    }
    return (unsigned long)time[0] * 1000000ul + (unsigned long)time[1] / 1000ul;
}

static int check_select(void) {
    int sockets[2];
    if (socketpair(1, 1, 0, sockets) != 0 || dup2(sockets[1], 63) != 63) {
        return 0;
    }
    if (sockets[1] != 63) {
        close(sockets[1]);
    }
    if (write(sockets[0], "x", 1) != 1) {
        return 0;
    }
    for (int call = 0; call < 2; ++call) {
        unsigned long set[2] = {1ul << 63, 0x1234};
        long timeout[2] = {0, 0};
        long result = call == 0 ? select(64, set, 0, 0, timeout)
            : syscall(270L, 64, set, 0, 0, timeout, 0);
        if (result != 1 || set[0] != (1ul << 63) || set[1] != 0x1234) {
            return 0;
        }
    }
    close(sockets[0]);
    close(63);
    return 1;
}

static int check_settings(void) {
    void *settings = g_settings_new("org.gtk.Settings.FileChooser");
    if (!g_settings_set_boolean(settings, "show-hidden", 1)) {
        return 0;
    }
    g_settings_sync();
    int fd = open("/root/.config/glib-2.0/settings/keyfile", 0);
    if (fd < 0) {
        return 0;
    }
    close(fd);
    char *argv[] = {"/usr/local/bin/nanami-desktop-probe", "--read-settings", 0};
    int child = 0, status = -1;
    int ok = posix_spawn(&child, argv[0], 0, 0, argv, environ) == 0
        && waitpid(child, &status, 0) == child && status == 0;
    g_settings_reset(settings, "show-hidden");
    g_settings_sync();
    return ok;
}

static int check_allocation(void) {
    save("/tmp/debian-allocation.log", "keep-size", 9);
    const char *path = "/tmp/nanami-fallocate";
    int fd = open(path, 0100 | 01000 | 2, 0600);
    // Linux amd64 stat/statfs buffers, as used by this amd64 Debian fixture.
    unsigned long before[15] = {0}, after[15] = {0}, stat[18] = {0};
    if (fd < 0 || write(fd, "old", 3) != 3 || fstatfs(fd, before) != 0
        || before[1] == 0 || before[2] == 0 || before[3] > before[2]
        || fstat(fd, stat) != 0 || stat[6] != 3) {
        return 0;
    }
    // Xfce, Xorg and this probe's own log modify free space concurrently.
    // Account for this inode in 512-byte st_blocks units. A sparse range
    // may require additional indirect blocks on its first allocation.
    unsigned long initial = stat[8];
    if (fallocate(fd, 1, 131072, 16384) != 0 || fstatfs(fd, after) != 0
        || after[1] != before[1] || after[2] != before[2] || after[3] > after[2]
        || fstat(fd, stat) != 0 || stat[6] != 3 || stat[8] < initial + 16384 / 512
        || lseek(fd, 0, 1) != 3) {
        return 0;
    }
    unsigned long reserved = stat[8], free_blocks = after[3];
    save("/tmp/debian-allocation.log", "grow", 4);
    if (fallocate(fd, 1, 131072, 16384) != 0 || fstatfs(fd, after) != 0
        || after[1] != before[1] || after[2] != before[2] || after[3] > after[2]
        || fstat(fd, stat) != 0 || stat[6] != 3 || stat[8] != reserved
        || lseek(fd, 0, 1) != 3 || fallocate(fd, 0, 131072, 16384) != 0
        || fstat(fd, stat) != 0 || stat[6] != 147456 || stat[8] != reserved
        || lseek(fd, 0, 1) != 3) {
        return 0;
    }
    char bytes[16] = {0};
    save("/tmp/debian-allocation.log", "data", 4);
    if (pread(fd, bytes, 3, 0) != 3 || bytes[0] != 'o' || bytes[1] != 'l' || bytes[2] != 'd'
        || pread(fd, bytes, sizeof(bytes), 131072) != (long)sizeof(bytes)) {
        return 0;
    }
    for (unsigned int i = 0; i < sizeof(bytes); ++i) {
        if (bytes[i] != 0) {
            return 0;
        }
    }
    int ok = ftruncate(fd, 0) == 0 && close(fd) == 0 && unlink(path) == 0;
    save("/tmp/debian-allocation.log", "memfd", 5);
    int memfd = (int)syscall(319L, "allocation", 0);
    ok &= memfd >= 0 && fallocate(memfd, 1, 4096, 4096) == 0
        && fstat(memfd, stat) == 0 && stat[6] == 0
        && fallocate(memfd, 0, 4096, 4096) == 0
        && fstat(memfd, stat) == 0 && stat[6] == 8192;
    close(memfd);
    if (ok) {
        if (free_blocks != after[3]) {
            const char note[] = "ok (inode stable, free space changed)";
            save("/tmp/debian-allocation.log", note, sizeof(note) - 1);
        } else {
            save("/tmp/debian-allocation.log", "ok", 2);
        }
    }
    return ok;
}

static int check_debian_tools(void) {
    char *argv[] = {"/bin/sh", "/usr/local/bin/nanami-debian-tools", 0};
    int child = 0, status = -1;
    return posix_spawn(&child, argv[0], 0, 0, argv, environ) == 0
        && waitpid(child, &status, 0) == child && status == 0;
}

/* A syscall can write retained COW backing without populating its guest PTE. */
static int check_deferred_fork(void) {
    const unsigned long bytes = 1024 * 1024;
    volatile unsigned char *memory = mmap(0, bytes, 3, 0x22, -1, 0);
    if (memory == (void *)-1) {
        return 0;
    }
    for (unsigned long offset = 0; offset < bytes; offset += 4096) {
        memory[offset] = 0x31;
    }
    int descriptors[2];
    if (pipe(descriptors) != 0 || write(descriptors[1], "r", 1) != 1) {
        return 0;
    }
    int child = fork();
    if (child == 0) {
        volatile unsigned char *target = memory + 192 * 4096;
        if (read(descriptors[0], (void *)target, 1) != 1) {
            _exit(31);
        }
        /* Do not CPU-touch target before forking the absent, private page. */
        int grandchild = fork();
        if (grandchild == 0) {
            if (*target != 'r') {
                _exit(33);
            }
            *target = 0xaa;
            _exit(*target != 0xaa);
        }
        int status = -1;
        if (grandchild < 0 || waitpid(grandchild, &status, 0) != grandchild
            || status != 0 || *target != 'r') {
            _exit(32);
        }
        _exit(0);
    }
    int status = -1;
    int ok = child > 0 && waitpid(child, &status, 0) == child
        && status == 0 && memory[192 * 4096] == 0x31;
    close(descriptors[0]);
    close(descriptors[1]);
    munmap((void *)memory, bytes);
    printf("[desktop.deferred-fork] status=%d preserved=%d\n", status, ok);
    return ok;
}

static int check_file_events(void) {
    int notify = inotify_init1(02000000 | 04000);
    unsigned int expected = 0x100 | 2 | 8 | 0x40 | 0x80 | 0x200;
    if (notify < 0 || inotify_add_watch(notify, "/tmp", expected | (1u << 24)) < 0) {
        return 0;
    }
    const char *first = "/tmp/nanami-inotify-a", *last = "/tmp/nanami-inotify-b";
    if (!save(last, "old", 3)) {
        return 0;
    }
    int old = open(last, 0);
    if (!save(first, "new", 3) || rename(first, last) != 0) {
        return 0;
    }
    char retained[3] = {0};
    int ok = old >= 0 && read(old, retained, 3) == 3
        && retained[0] == 'o' && retained[1] == 'l' && retained[2] == 'd';
    close(old);
    int current = open(last, 0);
    char replaced[3] = {0};
    ok &= current >= 0 && read(current, replaced, 3) == 3
        && replaced[0] == 'n' && replaced[1] == 'e' && replaced[2] == 'w';
    close(current);
    if (unlink(last) != 0) {
        return 0;
    }
    unsigned char events[8192];
    long bytes = read(notify, events, sizeof(events));
    unsigned int observed = 0, moved_from = 0, moved_to = 0;
    for (long offset = 0; offset + 16 <= bytes;) {
        unsigned int *entry = (unsigned int *)(events + offset);
        observed |= entry[1];
        if (entry[1] & 0x40) {
            moved_from = entry[2];
        }
        if (entry[1] & 0x80) {
            moved_to = entry[2];
        }
        offset += 16 + entry[3];
    }
    close(notify);
    return ok && (observed & expected) == expected && moved_from != 0 && moved_from == moved_to;
}

static int check_pidfd(void) {
    int child = fork();
    if (child < 0) {
        return 0;
    }
    if (child == 0) {
        usleep(200000);
        _exit(7);
    }
    int fd = (int)syscall(434L, child, 0);
    if (fd < 0) {
        return 0;
    }
    struct { int fd; short events, revents; } event = {fd, 1, 0};
    unsigned char info[128] = {0};
    int ok = poll(&event, 1, 5000) == 1 && (event.revents & 1) != 0
        && waitid(3, (unsigned int)fd, info, 4 | 0x1000000) == 0
        && *(unsigned int *)(info + 16) == (unsigned int)child
        && *(unsigned int *)(info + 24) == 7;
    int status = 0;
    ok &= waitpid(child, &status, 0) == child && status == (7 << 8);
    event.revents = 0;
    ok &= poll(&event, 1, 0) == 1 && (event.revents & (1 | 16)) == (1 | 16);
    close(fd);
    return ok;
}
extern void *g_app_info_create_from_commandline(const char *, const char *, int, void **);
extern int g_app_info_launch(void *, void *, void *, void **);

static void *launch_desktop_apps(void *result) {
    const char *commands[] = {"/bin/sh -c 'exec /usr/bin/thunar /root > /tmp/debian-thunar.log 2>&1'", "/usr/bin/xfce4-settings-manager", "/usr/bin/xfce4-about"};
    for (unsigned int i = 0; i < sizeof(commands) / sizeof(commands[0]); ++i) {
        void *error = 0;
        void *app = g_app_info_create_from_commandline(commands[i], 0, 0, &error);
        unsigned long begin = monotonic_us();
        if (app == 0 || !g_app_info_launch(app, 0, 0, &error)) {
            *(int *)result = 0;
            return 0;
        }
        printf("[desktop.launch] command=%s launch-us=%lu\n", commands[i], monotonic_us() - begin);
    }
    /* An active window can precede bash's PTY initialization. Publish
     * readiness from the interactive shell as it issues its first prompt. */
    char *argv[] = {"/usr/bin/exo-open", "--launch", "TerminalEmulator", "/bin/sh", "-c",
        "printf 'Debian terminal on Alter/Linux\n'; "
        "export PROMPT_COMMAND='unset PROMPT_COMMAND; "
        "nanamiready() { printf ready > /tmp/debian-desktop-terminal-input; }; "
        "printf ok > /tmp/debian-desktop-terminal-ok'; "
        "exec /bin/bash --noprofile --norc -i", 0};
    int child = 0;
    *(int *)result = posix_spawn(&child, argv[0], 0, 0, argv, environ) == 0;
    return 0;
}

static int thread_finished;

static int check_process_creation(void) {
    const unsigned long bytes = 8ul * 1024 * 1024;
    volatile unsigned char *memory = mmap(0, bytes, 3, 0x22, -1, 0);
    if (memory == (void *)-1) {
        return 0;
    }
    for (unsigned long offset = 0; offset < bytes; offset += 4096) {
        memory[offset] = (unsigned char)(offset / 4096);
    }
    char *argv[] = {"/usr/bin/true", 0};
    const char *modes[] = {"fork", "vfork", "posix_spawn"};
    int ok = 1;
    for (int mode = 0; mode < 3 && ok; ++mode) {
        for (int sample = 0; sample < 3 && ok; ++sample) {
            int child, status = -1;
            unsigned long begin = monotonic_us();
            if (mode == 2) {
                if (posix_spawn(&child, argv[0], 0, 0, argv, environ) != 0) {
                    ok = 0;
                    break;
                }
            } else {
                child = mode == 0 ? fork() : vfork();
                if (child == 0) {
                    execve(argv[0], argv, environ);
                    _exit(127);
                }
            }
            unsigned long created = monotonic_us();
            if (child <= 0 || waitpid(child, &status, 0) != child || status != 0) {
                ok = 0;
                break;
            }
            printf("[desktop.create] mode=%s sample=%d call-us=%lu total-us=%lu\n",
                   modes[mode], sample, created - begin, monotonic_us() - begin);
        }
    }
    for (unsigned long offset = 0; offset < bytes; offset += 4096) {
        if (memory[offset] != (unsigned char)(offset / 4096)) {
            ok = 0;
            break;
        }
    }
    return munmap((void *)memory, bytes) == 0 && ok;
}

static int spawn_child(void) {
    char *argv[] = {"/usr/bin/true", 0};
    int child = 0, status = -1;
    unsigned long begin = monotonic_us();
    int spawned = posix_spawn(&child, argv[0], 0, 0, argv, environ);
    unsigned long created = monotonic_us();
    if (spawned != 0) {
        return 0;
    }
    int waited = waitpid(child, &status, 0);
    printf("[desktop.spawn] posix_spawn=%d child=%d create-us=%lu wait-us=%lu status=%d\n",
           spawned, child, created - begin, monotonic_us() - created, status);
    return waited == child && status == 0;
}

static void *spawn_worker(void *result) {
    save("/tmp/debian-desktop-probe-stage", "worker-start\n", 13);
    *(int *)result = spawn_child() && check_process_creation();
    save("/tmp/debian-desktop-probe-stage", "worker-end\n", 11);
    return 0;
}

static void *background(void *unused) {
    (void)unused;
    while (!__atomic_load_n(&thread_finished, __ATOMIC_ACQUIRE)) {
        usleep(10000);
    }
    return 0;
}

static int spawn_with_another_thread(void) {
    unsigned long thread;
    if (pthread_create(&thread, 0, background, 0) != 0) {
        return 0;
    }
    int ok = spawn_child();
    unsigned long worker;
    int worker_ok = 0;
    if (ok) {
        ok = pthread_create(&worker, 0, spawn_worker, &worker_ok) == 0;
        if (ok) {
            int joined = pthread_join(worker, 0);
            ok = joined == 0 && worker_ok;
        }
    }
    __atomic_store_n(&thread_finished, 1, __ATOMIC_RELEASE);
    return pthread_join(thread, 0) == 0 && ok;
}

static int save(const char *path, const char *text, unsigned long bytes) {
    int fd = open(path, 0100 | 01000 | 1, 0644);
    if (fd < 0) {
        return 0;
    }
    int ok = write(fd, text, bytes) == (long)bytes;
    close(fd);
    return ok;
}

static Window desktop_terminal(Display *display, Window root) {
    Atom type = 0;
    int format = 0;
    unsigned long count = 0, remaining = 0;
    unsigned char *clients = 0;
    XGetWindowProperty(display, root, XInternAtom(display, "_NET_CLIENT_LIST", 0),
                       0, 256, 0, 0, &type, &format, &count, &remaining, &clients);
    int panel = 0, desktop = 0, files = 0, settings = 0, about = 0;
    Window target = 0;
    if (format == 32 && clients != 0) {
        for (unsigned long i = 0; i < count; ++i) {
            unsigned char *name = 0;
            unsigned long bytes = 0;
            XGetWindowProperty(display, ((Window *)clients)[i],
                               XInternAtom(display, "WM_CLASS", 0), 0, 256, 0, 0,
                               &type, &format, &bytes, &remaining, &name);
            if (format == 8 && name != 0 && bytes != 0) {
                panel |= strcmp((const char *)name, "xfce4-panel") == 0;
                desktop |= strcmp((const char *)name, "xfdesktop") == 0;
                if (strcmp((const char *)name, "xfce4-terminal") == 0) {
                    target = ((Window *)clients)[i];
                }
                files |= strcmp((const char *)name, "thunar") == 0 || strcmp((const char *)name, "Thunar") == 0;
                settings |= strcmp((const char *)name, "xfce4-settings-manager") == 0;
                about |= strcmp((const char *)name, "xfce4-about") == 0;
            }
            if (name != 0) {
                XFree(name);
            }
        }
    }
    if (clients != 0) {
        XFree(clients);
    }
    static int previous = -1;
    int terminal = target != 0;
    int state = panel | (desktop << 1) | (terminal << 2) | (files << 3) | (settings << 4) | (about << 5);
    if (state != previous) {
        printf("[desktop.clients] panel=%d desktop=%d terminal=%d files=%d settings=%d about=%d\n", panel, desktop, terminal, files, settings, about);
        previous = state;
    }
    return panel && desktop && files && settings && about ? target : 0;
}

static int activate_terminal(Display *display, Window root, Window target, unsigned long time) {
    /* The concurrently launched clients can finish in any stacking order.
     * Ask Xfwm to switch tasks (EWMH 3.8) and require its acknowledgement.
     * The pointer challenge and the subsequent shell input still use USB. */
    Atom active = XInternAtom(display, "_NET_ACTIVE_WINDOW", 0);
    Atom window = XInternAtom(display, "WINDOW", 0);
    union event request = {.message = {
        .type = 33, .display = display, .window = target, .message_type = active,
        .format = 32, .data = {2, (long)time, 0, 0, 0},
    }};
    if (!XSendEvent(display, root, 0, (1L << 19) | (1L << 20), &request)) {
        return 0;
    }
    for (int attempt = 0; attempt < 100; ++attempt) {
        Atom type = 0;
        int format = 0;
        unsigned long count = 0, remaining = 0;
        unsigned char *value = 0;
        int result = XGetWindowProperty(display, root, active, 0, 1, 0, window,
                                        &type, &format, &count, &remaining, &value);
        /* Only the first WINDOW is the active client. Xfwm appends a
         * timestamp, so a one-element read can leave bytes remaining. */
        int focused = result == 0 && type == window && format == 32 && count == 1
            && value && *(Window *)value == target;
        if (value) XFree(value);
        if (focused) {
            printf("[desktop.terminal] active window=%lu\n", target);
            return 1;
        }
        usleep(100000);
    }
    return 0;
}

static int check_terminal_and_desktop(Display *display, Window root, unsigned long time) {
    unsigned long thread;
    int launched = 0;
    if (pthread_create(&thread, 0, launch_desktop_apps, &launched) != 0
        || pthread_join(thread, 0) != 0 || !launched) {
        return 0;
    }
    for (int attempt = 0; attempt < 1200; ++attempt) {
        Window target = desktop_terminal(display, root);
        if (target) {
            int fd = open("/tmp/debian-desktop-terminal-ok", 0);
            if (fd >= 0) {
                close(fd);
                return activate_terminal(display, root, target, time);
            }
        }
        usleep(100000);
    }
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 2 && strcmp(argv[1], "--read-settings") == 0) {
        return !g_settings_get_boolean(g_settings_new("org.gtk.Settings.FileChooser"), "show-hidden");
    }
    save("/tmp/debian-desktop-probe-stage", "main\n", 5);
    if (!check_select()) {
        save("/tmp/debian-desktop-probe-stage", "select-failed\n", 14);
        return 13;
    }
    if (!check_allocation()) {
        save("/tmp/debian-desktop-probe-stage", "fallocate-failed\n", 17);
        return 10;
    }
    if (!check_settings()) {
        save("/tmp/debian-desktop-probe-stage", "settings-failed\n", 16);
        return 12;
    }
    if (!check_deferred_fork()) {
        save("/tmp/debian-desktop-probe-stage", "deferred-fork-failed\n", 21);
        return 14;
    }
    if (!check_debian_tools()) {
        save("/tmp/debian-desktop-probe-stage", "debian-tools-failed\n", 20);
        return 11;
    }
    if (!spawn_with_another_thread()) {
        save("/tmp/debian-desktop-probe-stage", "spawn-failed\n", 13);
        return 4;
    }
    if (!save("/tmp/debian-desktop-spawn-ok", "ok\n", 3)) {
        return 5;
    }
    save("/tmp/debian-desktop-probe-stage", "spawn-ok\n", 9);
    if (!check_file_events()) {
        save("/tmp/debian-desktop-probe-stage", "inotify-failed\n", 15);
        return 8;
    }
    if (!check_pidfd()) {
        save("/tmp/debian-desktop-probe-stage", "pidfd-failed\n", 13);
        return 9;
    }
    save("/tmp/debian-desktop-probe-stage", "compat-ok\n", 10);
    Display *display = 0;
    for (int attempt = 0; attempt < 1800 && display == 0; ++attempt) {
        display = XOpenDisplay(":0");
        if (display == 0) {
            usleep(100000);
        }
    }
    if (display == 0) {
        return 1;
    }
    Window root = XDefaultRootWindow(display);
    Window geometry_root = 0;
    int root_x = 0, root_y = 0;
    unsigned int geometry[2] = {0}, border = 0, depth = 0;
    if (!XGetGeometry(display, root, &geometry_root, &root_x, &root_y,
                      &geometry[0], &geometry[1], &border, &depth)
        || !save("/tmp/debian-desktop-geometry", (const char *)geometry, sizeof(geometry))) {
        return 7;
    }
    Atom check = XInternAtom(display, "_NET_SUPPORTING_WM_CHECK", 0);
    int ready = 0;
    for (int attempt = 0; attempt < 1800 && !ready; ++attempt) {
        Atom type = 0;
        int format = 0;
        unsigned long count = 0, remaining = 0;
        unsigned char *value = 0;
        XGetWindowProperty(display, root, check, 0, 1, 0, 0,
                           &type, &format, &count, &remaining, &value);
        ready = format == 32 && count == 1 && value != 0 && *(Window *)value != 0;
        if (value != 0) {
            XFree(value);
        }
        if (!ready) {
            usleep(100000);
        }
    }
    if (!ready) {
        return 2;
    }
    Window window = XCreateSimpleWindow(display, root, 80, 80, 320, 160, 0, 0, 0x317895);
    XStoreName(display, window, "Nanami Debian desktop input check");
    XSelectInput(display, window, 1 | (1L << 2) | (1L << 17));
    XMapWindow(display, window);
    XSync(display, 0);
    int x = 0, y = 0;
    Window child = 0;
    int clicked = 0;
    unsigned int matched = 0;
    const char expected[] = "nanami-xfce";
    for (;;) {
        union event event;
        XNextEvent(display, &event);
        if (event.key.type == 19) { /* MapNotify, after the window manager places it. */
            XSetInputFocus(display, window, 1, 0);
            XSync(display, 0);
            XTranslateCoordinates(display, window, root, 160, 80, &x, &y, &child);
            unsigned int point[2] = {(unsigned int)x, (unsigned int)y};
            if (!save("/tmp/debian-desktop-ready", (const char *)point, sizeof(point))) {
                return 3;
            }
        } else if (event.key.type == 4) {
            clicked = 1;
        } else if (event.key.type == 2) {
            char text[16];
            unsigned long symbol = 0;
            int bytes = XLookupString(&event.key, text, sizeof(text), &symbol, 0);
            for (int i = 0; i < bytes; ++i) {
                if (text[i] == expected[matched]) {
                    ++matched;
                } else {
                    matched = 0;
                }
            }
        }
        if (clicked && matched == sizeof(expected) - 1) {
            save("/tmp/debian-desktop-x11-input-ok", "ok\n", 3);
            if (!check_terminal_and_desktop(display, root, event.key.time)) {
                save("/tmp/debian-desktop-probe-stage", "apps-failed\n", 12);
                return 6;
            }
            return !save("/tmp/debian-desktop-input-ok", "ok\n", 3);
        }
    }
}
