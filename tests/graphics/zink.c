// Verify EGL and GLX context creation, GLSL compilation and OpenGL readback.
#define _POSIX_C_SOURCE 200809L
#define GL_GLEXT_PROTOTYPES 1
#include <EGL/egl.h>
#include <EGL/eglext.h>
#ifdef NANAMI_FREEBSD_STATIC
#include <GL/glcorearb.h>
#include <fcntl.h>
#include <sys/ioctl.h>
#else
#include <X11/Xlib.h>
#include <X11/Xutil.h>
#include <GL/glx.h>
#include <GL/glxext.h>
#include "x11-readback.h"
#endif
#include <unistd.h>
#include <stdint.h>
#include "engine.h"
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
        fprintf(stderr, "%s failed\n", op);
        exit(EXIT_FAILURE);
    }
}

#include "zink-context.h"
#include "zink-readback.h"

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
    int compare = argc == 3 && !strcmp(argv[2], "pipeline");
    int glx = argc == 3 && !strcmp(argv[2], "glx");
    int windowed = glx || (argc == 3 && !strcmp(argv[2], "x11"));
    int intel = argc >= 2 && (!strcmp(argv[1], "venus-intel") || !strcmp(argv[1], "intel"));
    int venus = argc >= 2 && (!strcmp(argv[1], "venus-intel") || !strcmp(argv[1], "venus-lvp"));
    if ((!windowed && !compare && argc != 2) || (!venus && !intel && strcmp(argv[1], "lvp"))) {
        fprintf(stderr, "Usage: %s intel|lvp|venus-lvp|venus-intel [x11|glx|pipeline]\n", argv[0]);
        return 2;
    }
    uint64_t start = now_ns();
    struct zink_context ctx = {0};
#ifdef NANAMI_FREEBSD_STATIC
    check(!windowed && venus, "static surfaceless Venus");
    int master = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    check(master >= 0 && ioctl(master, _IO('N', 0x76), 0) == 0, "FreeBSD GPU service");
    check(!setenv("MESA_LOADER_DRIVER_OVERRIDE", "zink", 1), "select Zink");
#else
    if (windowed) {
        check(XInitThreads(), "XInitThreads");
        ctx.x = XOpenDisplay(NULL);
        check(ctx.x != NULL, "XOpenDisplay");
    }
    if (glx)
        init_glx(&ctx);
    else
#endif
        init_egl(&ctx, windowed);
    uint64_t init = now_ns() - start;
    const char *renderer = (const char *)glGetString(GL_RENDERER);
    check(renderer != NULL, "GL_RENDERER");
    printf("renderer=%s version=%s\n", renderer, glGetString(GL_VERSION));
    check(strstr(renderer, "zink") &&
          (intel ? strstr(renderer, "Intel") && !strstr(renderer, "llvmpipe") :
                   strstr(renderer, "llvmpipe") != NULL) &&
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
    glUniform1f(glGetUniformLocation(program, "ySign"), windowed ? -1.0f : 1.0f);
    GLuint vao;
    glGenVertexArrays(1, &vao);
    glBindVertexArray(vao);
    glViewport(0, 0, SIDE, SIDE);
    const int profiling = getenv("NANAMI_VENUS_PROFILE") != NULL;
    uint64_t elapsed = 0, draw = 0, swapped = 0, latency[FRAMES];
#ifdef __linux__
    struct engine_snapshot engine = {0};
#endif
    for (unsigned frame = 0; frame <= FRAMES; ++frame) {
#ifdef __linux__
        if (frame == 1 && !engine_check(&engine, argv[1], 0)) return EXIT_FAILURE;
#endif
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
        verify_readback(pixels, 0, windowed);
        if (windowed) {
            start = now_ns();
            swap_window(&ctx);
            if (frame) swapped += now_ns() - start;
        }
    }
#ifdef __linux__
    if (!engine_check(&engine, argv[1], 1)) return EXIT_FAILURE;
#endif
    if (windowed) {
        glFinish();
#ifndef NANAMI_FREEBSD_STATIC
        XSync(ctx.x, False);
#endif
        printf("X11 swap-mean-ns=%llu\n", (unsigned long long)(swapped / FRAMES));
        fflush(stdout);
        sleep(5); // Allow the harness to verify the actual composited pixels.
#ifndef NANAMI_FREEBSD_STATIC
        if (getenv("NANAMI_CHECK_X11")) {
            XImage *image = XGetImage(ctx.x, ctx.window, 0, 0, SIDE, SIDE, AllPlanes, ZPixmap);
            check(image && image->bits_per_pixel == 32 && image->byte_order == LSBFirst &&
                  image->red_mask == 0xff0000 && image->green_mask == 0xff00 &&
                  image->blue_mask == 0xff && image->bytes_per_line >= SIDE * 4, "X11 window image");
            int valid = check_x11_pixels(image->data, SIDE, image->bytes_per_line);
            XDestroyImage(image);
            check(valid, "Zink window presentation");
        }
#endif
    }
    if (profiling) {
        qsort(latency, FRAMES, sizeof(*latency), compare_ns);
        printf("draw-ns=%llu read-ns=%llu frame-ns p50=%llu p95=%llu max=%llu\n",
               (unsigned long long)(draw / FRAMES), (unsigned long long)((elapsed - draw) / FRAMES),
               (unsigned long long)latency[(FRAMES - 1) / 2],
               (unsigned long long)latency[(FRAMES * 95 + 99) / 100 - 1],
               (unsigned long long)latency[FRAMES - 1]);
    }
    if (compare) compare_readback();
    glDeleteVertexArrays(1, &vao);
    glDeleteProgram(program);
    glDeleteShader(vert);
    glDeleteShader(frag);
    close_context(&ctx);
#ifdef NANAMI_FREEBSD_STATIC
    close(master);
#endif
    printf("PASS Zink backend=%s frames=%d init-ns=%llu draw-read-mean-ns=%llu\n",
           argv[1], FRAMES, (unsigned long long)init, (unsigned long long)(elapsed / FRAMES));
}
