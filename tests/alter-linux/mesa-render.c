/* Check the Debian desktop's unmodified GL stack one backend at a time.
 * Run each case in a fresh process. Do not use backend overrides. */
#define _POSIX_C_SOURCE 200809L
#define GL_GLEXT_PROTOTYPES
#include <EGL/egl.h>
#include <EGL/eglext.h>
#include <GL/gl.h>
#include <GL/glx.h>
#include <stdio.h>
#include <string.h>
#include <time.h>

enum { SIDE = 64 };

static long long now_ns(void) {
    struct timespec t;
    return clock_gettime(CLOCK_MONOTONIC, &t) ? -1 : t.tv_sec * 1000000000LL + t.tv_nsec;
}

static GLuint shader(GLenum kind, const char *src) {
    GLuint id = glCreateShader(kind);
    glShaderSource(id, 1, &src, NULL);
    glCompileShader(id);
    GLint ok = 0;
    glGetShaderiv(id, GL_COMPILE_STATUS, &ok);
    if (ok) return id;
    char log[512] = {0};
    glGetShaderInfoLog(id, sizeof(log), NULL, log);
    fprintf(stderr, "GL shader compilation failed %s\n", log);
    glDeleteShader(id);
    return 0;
}

/* Exercise shader compilation and rasterization. A working renderer string
 * alone does not prove either. The inside and outside samples avoid edges. */
static int draw(long long start) {
    long long ready = now_ns();
    const GLubyte *name = glGetString(GL_RENDERER);
    if (!name || ready < start) return 2;
    printf("renderer=%s init-ns=%lld\n", name, ready - start);
    GLuint vs = shader(GL_VERTEX_SHADER,
        "#version 110\nattribute vec2 pos; void main() { gl_Position = vec4(pos,0.,1.); }");
    GLuint fs = shader(GL_FRAGMENT_SHADER,
        "#version 110\nvoid main() { gl_FragColor = vec4(0.,1.,0.,1.); }");
    if (!vs || !fs) return 3;
    GLuint program = glCreateProgram();
    glAttachShader(program, vs);
    glAttachShader(program, fs);
    glBindAttribLocation(program, 0, "pos");
    glLinkProgram(program);
    GLint linked = 0;
    glGetProgramiv(program, GL_LINK_STATUS, &linked);
    if (!linked) return 4;
    glUseProgram(program);
    const GLfloat corners[] = {-1,-1, 1,-1, -1,1};
    glViewport(0, 0, SIDE, SIDE);
    glClearColor(1,0,0,1);
    glClear(GL_COLOR_BUFFER_BIT);
    glVertexAttribPointer(0, 2, GL_FLOAT, GL_FALSE, 0, corners);
    glEnableVertexAttribArray(0);
    glDrawArrays(GL_TRIANGLES, 0, 3);
    GLubyte a[4] = {0}, b[4] = {0};
    glReadPixels(16,16,1,1,GL_RGBA,GL_UNSIGNED_BYTE,a);
    glReadPixels(48,48,1,1,GL_RGBA,GL_UNSIGNED_BYTE,b);
    long long end = now_ns();
    GLenum error = glGetError();
    glDisableVertexAttribArray(0);
    glUseProgram(0);
    glDeleteProgram(program);
    glDeleteShader(vs);
    glDeleteShader(fs);
    printf("inside=%u,%u,%u outside=%u,%u,%u error=%#x draw-ns=%lld\n",
           a[0],a[1],a[2],b[0],b[1],b[2],error,end-ready);
    return end >= ready && !error && !a[0] && a[1]==255 && !a[2] &&
           b[0]==255 && !b[1] && !b[2] ? 0 : 5;
}

static int run_egl(int offscreen, long long start) {
    EGLDisplay display = offscreen
        ? eglGetPlatformDisplay(EGL_PLATFORM_SURFACELESS_MESA, NULL, NULL)
        : eglGetDisplay(EGL_DEFAULT_DISPLAY);
    if (display == EGL_NO_DISPLAY || !eglInitialize(display, NULL, NULL)) return 10;
    printf("egl-vendor=%s\n", eglQueryString(display, EGL_VENDOR));
    if (!eglBindAPI(EGL_OPENGL_API)) return 11;
    const EGLint attrs[] = {
        EGL_RENDERABLE_TYPE,EGL_OPENGL_BIT, EGL_SURFACE_TYPE,EGL_PBUFFER_BIT,
        EGL_RED_SIZE,8, EGL_GREEN_SIZE,8, EGL_BLUE_SIZE,8, EGL_NONE
    };
    EGLConfig config;
    EGLint count = 0;
    if (!eglChooseConfig(display,attrs,&config,1,&count) || count != 1) return 12;
    const EGLint size[] = { EGL_WIDTH,SIDE, EGL_HEIGHT,SIDE, EGL_NONE };
    EGLSurface buffer = eglCreatePbufferSurface(display,config,size);
    if (buffer == EGL_NO_SURFACE) return 13;
    EGLContext ctx = eglCreateContext(display,config,EGL_NO_CONTEXT,NULL);
    if (ctx == EGL_NO_CONTEXT || !eglMakeCurrent(display,buffer,buffer,ctx)) return 14;
    int status = draw(start);
    if (!eglMakeCurrent(display,EGL_NO_SURFACE,EGL_NO_SURFACE,EGL_NO_CONTEXT) ||
        !eglDestroyContext(display,ctx) || !eglDestroySurface(display,buffer) ||
        !eglTerminate(display)) return 15;
    return status;
}

static int run_glx(long long start) {
    Display *dpy = XOpenDisplay(NULL);
    if (!dpy) return 20;
    int error, event;
    if (!glXQueryExtension(dpy,&error,&event)) return 21;
    int attrs[] = {GLX_RGBA,GLX_DOUBLEBUFFER,GLX_RED_SIZE,8,GLX_GREEN_SIZE,8,GLX_BLUE_SIZE,8,None};
    int screen = DefaultScreen(dpy);
    XVisualInfo *vi = glXChooseVisual(dpy,screen,attrs);
    if (!vi) return 22;
    GLXContext ctx = glXCreateContext(dpy,vi,NULL,True);
    if (!ctx) return 23;
    Window root = RootWindow(dpy,screen);
    XSetWindowAttributes wa = {0};
    wa.colormap = XCreateColormap(dpy,root,vi->visual,AllocNone);
    Window win = XCreateWindow(dpy,root,0,0,SIDE,SIDE,0,vi->depth,InputOutput,
                               vi->visual,CWColormap,&wa);
    XMapWindow(dpy,win);
    XSync(dpy,False);
    if (!glXMakeCurrent(dpy,win,ctx)) return 24;
    int status = draw(start);
    glXSwapBuffers(dpy,win);
    XSync(dpy,False);
    glXMakeCurrent(dpy,None,NULL);
    glXDestroyContext(dpy,ctx);
    XDestroyWindow(dpy,win);
    XFreeColormap(dpy,wa.colormap);
    XFree(vi);
    XCloseDisplay(dpy);
    return status;
}

int main(int argc, char **argv) {
    if (argc != 2) return 1;
    setbuf(stdout,NULL);
    long long start = now_ns();
    if (start < 0) return 1;
    int result;
    if (!strcmp(argv[1],"glx")) {
        result = run_glx(start);
    } else if (!strcmp(argv[1],"egl") || !strcmp(argv[1],"surfaceless")) {
        result = run_egl(!strcmp(argv[1],"surfaceless"),start);
        if (result) fprintf(stderr,"egl-error=%#x\n", eglGetError());
    } else {
        return 1;
    }
    printf("mesa-render mode=%s status=%d\n",argv[1],result);
    return result;
}
