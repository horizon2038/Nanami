/* Graphics session worker. Keep the client ICD and renderer ICD in
 * separate address spaces and use virglrenderer's Venus render server. */
#define _GNU_SOURCE
#include <drm/drm.h>
#include <drm/virtgpu_drm.h>
#include <errno.h>
#include <fcntl.h>
#include <poll.h>
#include <inttypes.h>
#include <time.h>
#include <signal.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/syscall.h>
#include <sys/uio.h>
#include <sys/wait.h>
#include <unistd.h>
#include <virgl/virglrenderer.h>

/* Private worker ABI v7. Only the owner of the graphics session may bind.
 * Command bytes follow the header. No process pointers cross the boundary. */
enum { ABI = 7, MAX_COMMAND = 65536, MAX_CAPS = 4096, MAX_JOBS = 256 };
enum { OPEN = 1, BLOB, SUBMIT, UNREF, CLOSE, IMPORT = 7, LINEAR, TO_HOST, FROM_HOST };
struct capabilities { uint32_t abi, version, bytes, limit; };
struct request {
    uint64_t token, blob, bytes;
    uint32_t op, context, resource, flags, ring, length;
};
struct reply { uint64_t token; int32_t status, fd; };
_Static_assert(sizeof(struct request) == 48 && sizeof(struct reply) == 16, "worker ABI");
#define REGISTER _IOW('N', 0x70, struct capabilities)
#define RECEIVE _IOR('N', 0x71, struct request)
#define COMPLETE _IOW('N', 0x72, struct reply)
#define TRANSFER_NEXT _IOWR('N', 0x73, struct request)
#define NATIVE_ALIVE _IO('N', 0x74)

static int control(int fd, unsigned long request, void *arg) {
    int rc;
    do { rc = ioctl(fd, request, arg); } while (rc < 0 && errno == EINTR);
    return rc;
}

#include "linear.h"

static void complete(int fd, uint64_t token, int rc, int blob) {
    struct reply reply = {token, rc == 0 ? 0 : -EIO, blob};
    if (control(fd, COMPLETE, &reply) < 0) {
        perror("renderer completion");
        _exit(EXIT_FAILURE);
    }
}

static void retired(void *cookie, uint32_t context, uint32_t ring, uint64_t token) {
    (void)context;
    (void)ring;
    complete(*(int *)cookie, token, 0, -1);
}

static int create_blob(const struct request *req, int *fd) {
    struct virgl_renderer_resource_create_blob_args args = {
        .res_handle = req->resource, .ctx_id = req->context,
        .blob_mem = VIRGL_RENDERER_BLOB_MEM_HOST3D, .blob_flags = req->flags,
        .blob_id = req->blob, .size = req->bytes,
    };
    int rc = virgl_renderer_resource_create_blob(&args);
    if (rc) return rc;
    uint32_t type;
    rc = virgl_renderer_resource_export_blob(req->resource, &type, fd);
    if (rc || (type != VIRGL_RENDERER_BLOB_FD_TYPE_DMABUF && type != VIRGL_RENDERER_BLOB_FD_TYPE_SHM)) {
        virgl_renderer_resource_unref(req->resource);
        return rc ? rc : -EOPNOTSUPP;
    }
    virgl_renderer_ctx_attach_resource(req->context, req->resource);
    return 0;
}

static uint64_t now_ns(void);

struct transfers {
    uint64_t count, bytes, receive, copy, complete, chained;
};

// Consume only immediate successors selected by the supervisor. Bound
// the burst by the broker capacity so the exit pipe still gets serviced.
static int transfer_batch(int fd, struct request *req, int exchange, struct transfers *stats) {
    for (unsigned i = 0; ; ++i) {
        uint64_t start = stats ? now_ns() : 0;
        int rc = linear_transfer(req);
        uint64_t copied = stats ? now_ns() : 0;
        if (stats) {
            stats->copy += copied - start;
            stats->bytes += (uint64_t)(uint32_t)req->bytes * (req->bytes >> 32);
            ++stats->count;
        }
        int next = 0;
        if (exchange && !rc && i + 1 < MAX_JOBS) {
            // Only the original token is input. On a fault the supervisor
            // may already have retired this copy. Do not replay the token.
            next = control(fd, TRANSFER_NEXT, req);
        } else {
            if (rc) fprintf(stderr, "renderer transfer ctx=%u resource=%u error=%d\n",
                            req->context, req->resource, rc);
            complete(fd, req->token, rc, -1);
        }
        if (stats) stats->complete += now_ns() - copied;
        if (next <= 0) return next;
        if (next != 1 || (req->op != TO_HOST && req->op != FROM_HOST)) {
            errno = EPROTO;
            return -1;
        }
        if (stats) ++stats->chained;
    }
}

static void dispatch(int fd, struct request *req, void *command, int implicit_ack) {
    int rc = 0, blob = -1;
    switch (req->op) {
    case OPEN: {
        static const char name[] = "nanami";
        rc = virgl_renderer_context_create_with_flags(req->context, VIRTGPU_DRM_CAPSET_VENUS,
                                                       sizeof(name) - 1, name);
        break;
    }
    case BLOB:
        rc = create_blob(req, &blob);
        break;
    case LINEAR:
        rc = linear_create(req, &blob);
        break;
    case IMPORT: {
        // RECEIVE transfers a new descriptor to this process. On success
        // virglrenderer owns it until UNREF, including across GEM close.
        struct virgl_renderer_resource_import_blob_args args = {
            .res_handle = req->resource, .blob_mem = VIRGL_RENDERER_BLOB_MEM_HOST3D,
            .fd_type = VIRGL_RENDERER_BLOB_FD_TYPE_DMABUF, .fd = (int)req->blob,
            .size = req->bytes,
        };
        rc = virgl_renderer_resource_import_blob(&args);
        if (rc) close(args.fd);
        else virgl_renderer_ctx_attach_resource(req->context, req->resource);
        break;
    }
    case SUBMIT:
        if (req->length > MAX_COMMAND || req->length % 4) rc = -EINVAL;
        else if (req->length) rc = virgl_renderer_submit_cmd(command, req->context, req->length / 4);
        if (!rc && (req->flags & VIRTGPU_EXECBUF_FENCE_FD_OUT)) {
            rc = virgl_renderer_context_create_fence(req->context, 0, req->ring, req->token);
            if (!rc) return; /* The callback owns this completion. */
        } else if (!rc && implicit_ack) {
            return; /* The next RECEIVE acknowledges this unfenced command. */
        }
        break;
    case UNREF:
        virgl_renderer_ctx_detach_resource(req->context, req->resource);
        linear_release(virgl_renderer_resource_get_priv(req->resource));
        virgl_renderer_resource_unref(req->resource);
        return;
    case CLOSE:
        virgl_renderer_context_destroy(req->context);
        return;
    default:
        rc = -EINVAL;
    }
    if (rc) fprintf(stderr, "renderer request %u ctx=%u resource=%u error=%d\n",
                    req->op, req->context, req->resource, rc);
    complete(fd, req->token, rc, blob);
    if (blob >= 0) close(blob);
}

static uint64_t now_ns(void) {
    struct timespec time;
    if (clock_gettime(CLOCK_MONOTONIC, &time)) return 0;
    return (uint64_t)time.tv_sec * 1000000000 + time.tv_nsec;
}

static int serve(int fd, int client, int start) {
    static struct { struct capabilities info; uint64_t caps[MAX_CAPS / 8]; } registration;
    static struct { struct request req; uint64_t data[MAX_COMMAND / 8]; } message;
    uint32_t version = 0, bytes = 0;
    virgl_renderer_get_cap_set(VIRTGPU_DRM_CAPSET_VENUS, &version, &bytes);
    if (!bytes || bytes > MAX_CAPS) { errno = EOPNOTSUPP; return -1; }
    registration.info = (struct capabilities){ABI, version, bytes, MAX_COMMAND};
    virgl_renderer_fill_caps(VIRTGPU_DRM_CAPSET_VENUS, version, registration.caps);
    const uint32_t versions[] = {ABI, 6, 5, 2, 1};
    for (size_t i = 0; ; ++i) {
        registration.info.abi = versions[i];
        if (control(fd, REGISTER, &registration) == 0) break;
        if (errno != EINVAL || i + 1 == sizeof(versions) / sizeof(versions[0])) return -1;
    }
    if (write(start, "1", 1) != 1) return -1;
    close(start);
    const int profile = getenv("NANAMI_VENUS_PROFILE") != NULL;
    uint64_t submits = 0, fences = 0, blobs = 0, bytes_in = 0, max_size = 0;
    uint64_t receive_ns = 0, submit_ns = 0;
    struct transfers linear = {0};
    struct pollfd fds[] = {{fd, POLLIN, 0}, {client, POLLIN, 0}};
    for (;;) {
        int rc = poll(fds, 2, -1);
        if (rc < 0 && errno == EINTR) continue;
        if (rc < 0) return -1;
        if (fds[1].revents) {
            if (linear.count) {
                printf("transfers=%" PRIu64 " bytes=%" PRIu64 " chained=%" PRIu64 " ABI=%u average ns\n"
                       "receive=%" PRIu64 " copy=%" PRIu64 " complete=%" PRIu64 "\n",
                       linear.count, linear.bytes, linear.chained, registration.info.abi,
                       linear.receive / linear.count,
                       linear.copy / linear.count, linear.complete / linear.count);
            }
            if (profile && submits) {
                printf("venus submits=%" PRIu64 " fences=%" PRIu64 " blob-count=%" PRIu64
                       " command-bytes=%" PRIu64 " max=%" PRIu64 "\n"
                       "receive-mean-ns=%" PRIu64 " dispatch-mean-ns=%" PRIu64 "\n",
                       submits, fences, blobs, bytes_in, max_size, receive_ns / submits,
                       submit_ns / submits);
            }
            return 0;
        }
        if (!(fds[0].revents & POLLIN)) { errno = EIO; return -1; }
        uint64_t before = profile ? now_ns() : 0;
        if (control(fd, RECEIVE, &message) < 0) {
            if (errno == EAGAIN) continue; // cancelled between poll and receive
            return -1;
        }
        uint64_t after = profile ? now_ns() : 0;
        if (message.req.op == TO_HOST || message.req.op == FROM_HOST) {
            if (profile) linear.receive += after - before;
            if (transfer_batch(fd, &message.req, registration.info.abi >= 7,
                               profile ? &linear : NULL) < 0) return -1;
            continue;
        }
        dispatch(fd, &message.req, message.data, registration.info.abi >= 2);
        if (profile && message.req.op == SUBMIT) {
            submit_ns += now_ns() - after;
            receive_ns += after - before;
            ++submits;
            fences += !!(message.req.flags & VIRTGPU_EXECBUF_FENCE_FD_OUT);
            bytes_in += message.req.length;
            if (max_size < message.req.length) max_size = message.req.length;
        }
        if (profile && message.req.op == BLOB) ++blobs;
    }
}

/* ABI 3 reserves a single context for the native process that launched
 * this worker. vkr reads Vulkan commands from its ordinary Venus ring.
 * Only setup, waits on the CPU timeline and teardown pass through here. */
static int serve_native(int fd) {
    static struct {
        struct capabilities info;
        uint64_t caps[MAX_CAPS / 8 + 1];
    } registration;
    static struct { struct request req; uint64_t data[MAX_COMMAND / 8]; } message;
    uint32_t version = 0, bytes = 0;
    virgl_renderer_get_cap_set(VIRTGPU_DRM_CAPSET_VENUS, &version, &bytes);
    if (!bytes || bytes > MAX_CAPS) { errno = EOPNOTSUPP; return -1; }
    registration.info = (struct capabilities){3, version, bytes, MAX_COMMAND};
    virgl_renderer_fill_caps(VIRTGPU_DRM_CAPSET_VENUS, version, registration.caps);

    const struct request stream = {
        .context = 1, .resource = 1, .bytes = 8192, .flags = VIRTGPU_BLOB_FLAG_USE_MAPPABLE,
    };
    if (virgl_renderer_context_create_with_flags(stream.context, VIRTGPU_DRM_CAPSET_VENUS,
                                                  6, "nanami")) return -1;
    int blob = -1;
    int rc = -1;
    uint32_t last_resource = 0;
    if (create_blob(&stream, &blob)) goto finish;
    last_resource = stream.resource;
    memcpy((uint8_t *)registration.caps + bytes, &blob, sizeof(blob));
    if (control(fd, REGISTER, &registration)) goto finish;
    for (;;) {
        struct pollfd wait = {fd, POLLIN, 0};
        int n;
        /* Bound orphan lifetime if the native launcher disappears. */
        do { n = poll(&wait, 1, 30000); } while (n < 0 && errno == EINTR);
        if (!n) {
            if (!control(fd, NATIVE_ALIVE, NULL)) continue;
            break;
        }
        if (n != 1 || !(wait.revents & POLLIN) || control(fd, RECEIVE, &message)) break;
        if (message.req.context != stream.context) { errno = EPROTO; break; }
        if (message.req.op == CLOSE) { rc = 0; break; }
        if (message.req.op == BLOB) {
            if (!message.req.blob || !message.req.bytes ||
                message.req.flags != VIRTGPU_BLOB_FLAG_USE_MAPPABLE ||
                message.req.resource != last_resource + 1) { errno = EPROTO; break; }
            int data_fd = -1;
            int error = create_blob(&message.req, &data_fd);
            if (!error) ++last_resource;
            complete(fd, message.req.token, error, data_fd);
            if (data_fd >= 0) close(data_fd);
            if (error) break;
            continue;
        }
        if (message.req.op != SUBMIT || message.req.ring ||
            message.req.flags != VIRTGPU_EXECBUF_FENCE_FD_OUT) { errno = EPROTO; break; }
        dispatch(fd, &message.req, message.data, 0);
    }
finish:
    if (blob >= 0) close(blob);
    virgl_renderer_context_destroy(stream.context);
    while (last_resource) virgl_renderer_resource_unref(last_resource--);
    return rc;
}

static int init_renderer(int *fd, const char *icd) {
    *fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    if (*fd < 0 || setenv("VK_DRIVER_FILES", icd, 1)) return -1;
    static struct virgl_renderer_callbacks callbacks = {
        .version = VIRGL_RENDERER_CALLBACKS_VERSION,
        .write_context_fence = retired,
    };
    int flags = VIRGL_RENDERER_NO_VIRGL | VIRGL_RENDERER_VENUS | VIRGL_RENDERER_RENDER_SERVER |
                VIRGL_RENDERER_THREAD_SYNC | VIRGL_RENDERER_ASYNC_FENCE_CB | VIRGL_RENDERER_USE_EXTERNAL_BLOB;
    return virgl_renderer_init(fd, flags, &callbacks);
}

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[2], "--native")) {
        int fd;
        if (init_renderer(&fd, argv[1])) { perror("renderer initialization"); return 1; }
        int rc = serve_native(fd);
        if (rc) perror("native renderer");
        virgl_renderer_cleanup(&fd);
        close(fd);
        return rc != 0;
    }
    if (argc < 4) {
        fprintf(stderr, "Usage: %s RENDERER_ICD VENUS_ICD APPLICATION [ARGS...]\n", argv[0]);
        return 2;
    }
    int gate[2];
    if (pipe2(gate, O_CLOEXEC)) { perror("pipe"); return 1; }
    pid_t child = fork();
    if (child < 0) { perror("fork"); return 1; }
    if (!child) {
        char ready;
        close(gate[1]);
        if (read(gate[0], &ready, 1) != 1) _exit(1);
        close(gate[0]);
        unsetenv("VN_DEBUG");
        if (setenv("VK_DRIVER_FILES", argv[2], 1)) _exit(1);
        execvp(argv[3], argv + 3);
        perror("execvp");
        _exit(127);
    }
    close(gate[0]);
    int client = syscall(SYS_pidfd_open, child, 0);
    int fd;
    if (client < 0 || init_renderer(&fd, argv[1])) {
        perror("session setup");
        return 1;
    }
    int rc = serve(fd, client, gate[1]);
    if (rc) {
        perror("renderer service");
        kill(child, SIGTERM);
    }
    int status;
    if (waitpid(child, &status, 0) != child) rc = -1;
    virgl_renderer_cleanup(&fd);
    close(fd);
    close(client);
    return !rc && WIFEXITED(status) ? WEXITSTATUS(status) : 1;
}
