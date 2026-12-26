// Verify real EGL context creation, GLSL compilation and OpenGL readback.
#define _POSIX_C_SOURCE 200809L
#define GL_GLEXT_PROTOTYPES 1
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GL/glcorearb.h>
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <unistd.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <time.h>

enum { SIDE = 256, FRAMES = 64 };
static uint32_t pixels[SIDE * SIDE];

static uint64_t now_ns(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t)) exit(EXIT_FAILURE);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int compare_ns(const void *left, const void *right) {
    uint64_t a = *(const uint64_t *)left, b = *(const uint64_t *)right;
    return (a > b) - (a < b);
}

static void check(int success, const char *op) {
    if (!success) {
        fprintf(stderr, "%s failed (EGL %#x)\n", op, eglGetError());
        exit(EXIT_FAILURE);
    }
}

static GLuint shader(GLenum type, const char *src) {
    GLuint id = glCreateShader(type);
    glShaderSource(id, 1, &src, NULL);
    glCompileShader(id);
    GLint ok = 0;
    glGetShaderiv(id, GL_COMPILE_STATUS, &ok);
    if (!ok) {
        char errors[1024] = {0};
        glGetShaderInfoLog(id, sizeof(errors), NULL, errors);
        fprintf(stderr, "GLSL error %s\n", errors);
        exit(EXIT_FAILURE);
    }
    return id;
}

int main(int argc, char **argv) {
    int windowed = argc == 3 && !strcmp(argv[2], "x11");
    int venus = argc >= 2 && !strcmp(argv[1], "venus-lvp");
    if ((!windowed && argc != 2) || (!venus && strcmp(argv[1], "lvp"))) {
        fprintf(stderr, "Usage: %s lvp|venus-lvp [x11]\n", argv[0]);
        return 2;
    }
    uint64_t start = now_ns();
    Display *x = NULL;
    Window window = 0;
    Colormap colormap = 0;
    if (windowed) {
        check(XInitThreads(), "XInitThreads");
        x = XOpenDisplay(NULL);
        check(x != NULL, "XOpenDisplay");
    }
    EGLDisplay display = x ? eglGetPlatformDisplay(EGL_PLATFORM_X11_KHR, x, NULL) :
                             eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, NULL, NULL);
    check(display != EGL_NO_DISPLAY && eglInitialize(display, NULL, NULL), "eglInitialize");
    check(eglBindAPI(EGL_OPENGL_API), "eglBindAPI");
    const EGLint attrs[] = {
        EGL_SURFACE_TYPE, x ? EGL_WINDOW_BIT : EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, EGL_OPENGL_BIT,
        EGL_RED_SIZE, 8, EGL_GREEN_SIZE, 8, EGL_BLUE_SIZE, 8, EGL_ALPHA_SIZE, x ? 0 : 8, EGL_NONE,
    };
    EGLConfig config;
    EGLint count;
    check(eglChooseConfig(display, attrs, &config, 1, &count) && count == 1, "eglChooseConfig");
    const EGLint dims[] = {EGL_WIDTH, SIDE, EGL_HEIGHT, SIDE, EGL_NONE};
    EGLSurface surface;
    if (x) {
        EGLint visual;
        check(eglGetConfigAttrib(display, config, EGL_NATIVE_VISUAL_ID, &visual), "get visual");
        XVisualInfo query = {.visualid = (VisualID)visual, .screen = DefaultScreen(x)};
        int matches;
        XVisualInfo *vi = XGetVisualInfo(x, VisualIDMask | VisualScreenMask, &query, &matches);
        check(vi && matches > 0, "find X visual");
        Window root = RootWindow(x, vi->screen);
        colormap = XCreateColormap(x, root, vi->visual, AllocNone);
        XSetWindowAttributes options = {.colormap = colormap, .border_pixel = 0};
        window = XCreateWindow(x, root, 32, 32, SIDE, SIDE, 0, vi->depth, InputOutput,
                               vi->visual, CWColormap | CWBorderPixel, &options);
        XFree(vi);
        XStoreName(x, window, "Nanami Zink");
        XMapWindow(x, window);
        XSync(x, False);
        surface = eglCreatePlatformWindowSurface(display, config, &window, NULL);
    } else {
        surface = eglCreatePbufferSurface(display, config, dims);
    }
    check(surface != EGL_NO_SURFACE, "EGL surface");
    const EGLint profile[] = {
        EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, 3,
        EGL_CONTEXT_OPENGL_PROFILE_MASK, EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT, EGL_NONE,
    };
    EGLContext context = eglCreateContext(display, config, EGL_NO_CONTEXT, profile);
    check(context != EGL_NO_CONTEXT, "eglCreateContext");
    check(eglMakeCurrent(display, surface, surface, context), "eglMakeCurrent");
    uint64_t init = now_ns() - start;
    const char *renderer = (const char *)glGetString(GL_RENDERER);
    check(renderer != NULL, "GL_RENDERER");
    printf("renderer=%s version=%s\n", renderer, glGetString(GL_VERSION));
    check(strstr(renderer, "zink") && strstr(renderer, "llvmpipe") &&
          !!strstr(renderer, "Venus") == venus, "Zink backend selection");
    GLuint vert = shader(GL_VERTEX_SHADER,
        "#version 330 core\n"
        "const vec2 p[3]=vec2[3](vec2(-1,-1),vec2(1,-1),vec2(-1,1));"
        "uniform float ySign;void main(){gl_Position=vec4(p[gl_VertexID]*vec2(1,ySign),0,1);}");
    GLuint frag = shader(GL_FRAGMENT_SHADER,
        "#version 330 core\n"
        "out vec4 color;void main(){color=vec4(0,1,0,1);}");
    GLuint program = glCreateProgram();
    glAttachShader(program, vert);
    glAttachShader(program, frag);
    glLinkProgram(program);
    GLint ok = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &ok);
    check(ok, "glLinkProgram");
    glUseProgram(program);
    // X11 screen coordinates run downwards. Keep the captured triangle
    // in the upper-left, matching the Vulkan presentation probes.
    glUniform1f(glGetUniformLocation(program, "ySign"), x ? -1.0f : 1.0f);
    GLuint vao;
    glGenVertexArrays(1, &vao);
    glBindVertexArray(vao);
    glViewport(0, 0, SIDE, SIDE);
    const int profiling = getenv("NANAMI_VENUS_PROFILE") != NULL;
    uint64_t elapsed = 0, draw = 0, swapped = 0, latency[FRAMES];
    for (unsigned frame = 0; frame <= FRAMES; ++frame) {
        memset(pixels, 0, sizeof(pixels));
        start = now_ns();
        glClearColor(1, 0, 0, 1);
        glClear(GL_COLOR_BUFFER_BIT);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        uint64_t mid = profiling ? now_ns() : start;
        glReadPixels(0, 0, SIDE, SIDE, GL_RGBA, GL_UNSIGNED_BYTE, pixels);
        if (frame) {
            latency[frame - 1] = now_ns() - start;
            elapsed += latency[frame - 1];
            draw += mid - start;
        }
        check(glGetError() == GL_NO_ERROR, "OpenGL draw and readback");
        for (unsigned i = 0; i < SIDE * SIDE; ++i) {
            unsigned row = i / SIDE;
            unsigned sum = i % SIDE + (x ? SIDE - 1 - row : row) + 1;
            if (sum == SIDE) continue;
            if (pixels[i] != (sum < SIDE ? 0xff00ff00 : 0xff0000ff)) {
                fprintf(stderr, "Unexpected pixel %u = %#x\n", i, pixels[i]);
                return EXIT_FAILURE;
            }
        }
        if (x) {
            start = now_ns();
            check(eglSwapBuffers(display, surface), "eglSwapBuffers");
            if (frame) swapped += now_ns() - start;
        }
    }
    if (x) {
        glFinish();
        XSync(x, False);
        printf("X11 swap-mean-ns=%llu\n", (unsigned long long)(swapped / FRAMES));
        fflush(stdout);
        sleep(5); // Allow the harness to verify the actual composited pixels.
    }
    if (profiling) {
        qsort(latency, FRAMES, sizeof(*latency), compare_ns);
        printf("draw-ns=%llu read-ns=%llu frame-ns p50=%llu p95=%llu max=%llu\n",
               (unsigned long long)(draw / FRAMES), (unsigned long long)((elapsed - draw) / FRAMES),
               (unsigned long long)latency[(FRAMES - 1) / 2],
               (unsigned long long)latency[(FRAMES * 95 + 99) / 100 - 1],
               (unsigned long long)latency[FRAMES - 1]);
    }
    glDeleteVertexArrays(1, &vao);
    glDeleteProgram(program);
    glDeleteShader(vert);
    glDeleteShader(frag);
    check(eglMakeCurrent(display, EGL_NO_SURFACE, EGL_NO_SURFACE, EGL_NO_CONTEXT), "unbind");
    check(eglDestroyContext(display, context) && eglDestroySurface(display, surface)
          && eglTerminate(display), "EGL teardown");
    if (x) {
        XDestroyWindow(x, window);
        XFreeColormap(x, colormap);
        XCloseDisplay(x);
    }
    printf("PASS Zink backend=%s frames=%d init-ns=%llu draw-read-mean-ns=%llu\n",
           argv[1], FRAMES, (unsigned long long)init, (unsigned long long)(elapsed / FRAMES));
}
