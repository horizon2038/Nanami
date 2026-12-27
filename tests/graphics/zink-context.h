/* Exercise the application-facing EGL and GLX paths with identical GL work.
 * The static FreeBSD fixture only links the surfaceless EGL entry points. */
struct zink_context {
    EGLDisplay display;
    EGLSurface surface;
    EGLContext context;
#ifndef NANAMI_FREEBSD_STATIC
    Display *x;
    Window window;
    Colormap colormap;
    GLXContext glx;
#endif
};

#ifndef NANAMI_FREEBSD_STATIC
static void create_window(struct zink_context *c, XVisualInfo *vi, const char *title) {
    Display *x = c->x;
    Window root = RootWindow(x, vi->screen);
    c->colormap = XCreateColormap(x, root, vi->visual, AllocNone);
    XSetWindowAttributes options = {.colormap = c->colormap, .border_pixel = 0};
    c->window = XCreateWindow(x, root, 32, 32, SIDE, SIDE, 0, vi->depth, InputOutput,
                              vi->visual, CWColormap | CWBorderPixel, &options);
    XStoreName(x, c->window, title);
    XMapWindow(x, c->window);
    XSync(x, False);
}

static void init_glx(struct zink_context *c) {
    Display *x = c->x;
    int major, minor;
    check(glXQueryVersion(x, &major, &minor) && (major > 1 || (major == 1 && minor >= 3)),
          "GLX 1.3");
    const int attrs[] = {
        GLX_X_RENDERABLE, True, GLX_DRAWABLE_TYPE, GLX_WINDOW_BIT,
        GLX_RENDER_TYPE, GLX_RGBA_BIT, GLX_X_VISUAL_TYPE, GLX_TRUE_COLOR,
        GLX_RED_SIZE, 8, GLX_GREEN_SIZE, 8, GLX_BLUE_SIZE, 8, GLX_DOUBLEBUFFER, True,
        None,
    };
    int count;
    GLXFBConfig *configs = glXChooseFBConfig(x, DefaultScreen(x), attrs, &count);
    check(configs && count, "glXChooseFBConfig");
    XVisualInfo *vi = glXGetVisualFromFBConfig(x, configs[0]);
    check(vi != NULL, "glXGetVisualFromFBConfig");
    create_window(c, vi, "Nanami Zink GLX");
    XFree(vi);
    PFNGLXCREATECONTEXTATTRIBSARBPROC create = (PFNGLXCREATECONTEXTATTRIBSARBPROC)
        glXGetProcAddressARB((const GLubyte *)"glXCreateContextAttribsARB");
    check(create != NULL, "glXCreateContextAttribsARB entry");
    const int profile[] = {
        GLX_CONTEXT_MAJOR_VERSION_ARB, 3, GLX_CONTEXT_MINOR_VERSION_ARB, 3,
        GLX_CONTEXT_PROFILE_MASK_ARB, GLX_CONTEXT_CORE_PROFILE_BIT_ARB, None,
    };
    c->glx = create(x, configs[0], NULL, True, profile);
    XFree(configs);
    check(c->glx && glXIsDirect(x, c->glx), "direct GLX context");
    check(glXMakeCurrent(x, c->window, c->glx), "glXMakeCurrent");
    printf("GLX %d.%d direct\n", major, minor);
}
#endif

static void check_egl(int success, const char *op) {
    if (!success) {
        fprintf(stderr, "%s failed (EGL %#x)\n", op, eglGetError());
        exit(EXIT_FAILURE);
    }
}

static void init_egl(struct zink_context *c, int windowed) {
#ifndef NANAMI_FREEBSD_STATIC
    if (windowed)
        c->display = eglGetPlatformDisplay(EGL_PLATFORM_X11_KHR, c->x, NULL);
    else
#endif
        c->display = eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, NULL, NULL);
    EGLDisplay display = c->display;
    check_egl(display != EGL_NO_DISPLAY && eglInitialize(display, NULL, NULL), "eglInitialize");
    check_egl(eglBindAPI(EGL_OPENGL_API), "eglBindAPI");
    const EGLint attrs[] = {
        EGL_SURFACE_TYPE, windowed ? EGL_WINDOW_BIT : EGL_PBUFFER_BIT,
        EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT,
        EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, windowed ? 0 : 8,
        EGL_NONE,
    };
    EGLConfig config;
    EGLint count;
    check_egl(eglChooseConfig(display, attrs, &config, 1, &count) && count == 1, "eglChooseConfig");
    const EGLint dims[] = {EGL_WIDTH, SIDE, EGL_HEIGHT, SIDE, EGL_NONE};
#ifndef NANAMI_FREEBSD_STATIC
    if (windowed) {
        EGLint visual;
        check_egl(eglGetConfigAttrib(display, config, EGL_NATIVE_VISUAL_ID, &visual), "get visual");
        XVisualInfo query = {.visualid = (VisualID)visual, .screen = DefaultScreen(c->x)};
        int matches;
        XVisualInfo *vi = XGetVisualInfo(c->x, VisualIDMask | VisualScreenMask, &query, &matches);
        check(vi && matches > 0, "find X visual");
        create_window(c, vi, "Nanami Zink");
        XFree(vi);
        c->surface = eglCreatePlatformWindowSurface(display, config, &c->window, NULL);
    } else
#endif
        c->surface = eglCreatePbufferSurface(display, config, dims);
    check_egl(c->surface != EGL_NO_SURFACE, "EGL surface");
    const EGLint profile[] = {
        EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 3,
        EGL_CONTEXT_OPENGL_PROFILE_MASK, EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT, EGL_NONE,
    };
    c->context = eglCreateContext(display, config, EGL_NO_CONTEXT, profile);
    check_egl(c->context != EGL_NO_CONTEXT, "eglCreateContext");
    check_egl(eglMakeCurrent(display, c->surface, c->surface, c->context), "eglMakeCurrent");
}

static void swap_window(struct zink_context *c) {
#ifndef NANAMI_FREEBSD_STATIC
    if (c->glx) {
        glXSwapBuffers(c->x, c->window);
        return;
    }
#endif
    check_egl(eglSwapBuffers(c->display, c->surface), "eglSwapBuffers");
}

static void close_context(struct zink_context *c) {
#ifndef NANAMI_FREEBSD_STATIC
    if (c->glx) {
        check(glXMakeCurrent(c->x, None, NULL), "GLX unbind");
        glXDestroyContext(c->x, c->glx);
    } else
#endif
    {
        check_egl(eglMakeCurrent(c->display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT), "unbind");
        check_egl(eglDestroyContext(c->display, c->context) && eglDestroySurface(c->display, c->surface)
              && eglTerminate(c->display), "EGL teardown");
    }
#ifndef NANAMI_FREEBSD_STATIC
    if (c->x) {
        XDestroyWindow(c->x, c->window);
        XFreeColormap(c->x, c->colormap);
        XCloseDisplay(c->x);
    }
#endif
}
