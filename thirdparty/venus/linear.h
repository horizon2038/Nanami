/* Worker-side host storage for legacy VirtGPU transfers. The guest GEM
 * mapping owns a separate sealed memfd. The host copy is a real DMA-BUF
 * attached to the Venus context, owned by virglrenderer after import. */
#include <linux/udmabuf.h>
#include <sys/mman.h>

struct linear_storage {
    size_t size;
    unsigned char *guest, *host;
};

static void linear_release(struct linear_storage *storage) {
    if (!storage) return;
    if (storage->host) munmap(storage->host, storage->size);
    if (storage->guest) munmap(storage->guest, storage->size);
    free(storage);
}

static int linear_pages(size_t bytes, unsigned char **out) {
    int file = memfd_create("virtgpu", MFD_CLOEXEC | MFD_ALLOW_SEALING);
    if (file < 0) return -1;
    if (!ftruncate(file, bytes) && !fcntl(file, F_ADD_SEALS, F_SEAL_SHRINK)) {
        void *ptr = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, file, 0);
        if (ptr != MAP_FAILED) {
            *out = ptr;
            return file;
        }
    }
    close(file);
    return -1;
}

static int linear_create(const struct request *req, int *fd) {
    struct linear_storage *storage = calloc(1, sizeof(*storage));
    if (!storage) return -ENOMEM;
    storage->size = req->bytes;
    int error = -ENOMEM;
    int guest = linear_pages(storage->size, &storage->guest);
    if (guest < 0) goto fail;
    int host = linear_pages(storage->size, &storage->host);
    if (host < 0) goto fail;
    int exporter = open("/dev/udmabuf", O_RDWR | O_CLOEXEC);
    if (exporter < 0) {
        close(host);
        goto fail;
    }
    struct udmabuf_create window = {
        .memfd = host, .flags = UDMABUF_FLAGS_CLOEXEC, .size = storage->size,
    };
    int dma = control(exporter, UDMABUF_CREATE, &window);
    close(exporter);
    close(host);
    if (dma < 0) goto fail;
    struct virgl_renderer_resource_import_blob_args args = {
        .res_handle = req->resource, .blob_mem = VIRGL_RENDERER_BLOB_MEM_HOST3D,
        .fd_type = VIRGL_RENDERER_BLOB_FD_TYPE_DMABUF, .fd = dma, .size = storage->size,
    };
    error = virgl_renderer_resource_import_blob(&args);
    if (error) {
        close(dma);
        goto fail;
    }
    virgl_renderer_resource_set_priv(req->resource, storage);
    virgl_renderer_ctx_attach_resource(req->context, req->resource);
    *fd = guest;
    return 0;
fail:
    if (guest >= 0) close(guest);
    linear_release(storage);
    return error;
}

static int linear_transfer(const struct request *req) {
    const struct linear_storage *storage = virgl_renderer_resource_get_priv(req->resource);
    const size_t guest = (uint32_t)req->blob, host = req->blob >> 32;
    const size_t line = (uint32_t)req->bytes, rows = req->bytes >> 32, pitch = req->ring;
    if (!storage || !line || !rows || line > pitch || guest >= storage->size ||
        host >= storage->size) return -EINVAL;
    size_t left = storage->size - (guest > host ? guest : host);
    if (line > left || rows - 1 > (left - line) / pitch) return -EINVAL;
    unsigned char *a = storage->guest + guest, *b = storage->host + host;
    unsigned char *src = req->op == TO_HOST ? a : b;
    unsigned char *dst = req->op == TO_HOST ? b : a;
    if (line == pitch) {
        memcpy(dst, src, rows * line);
    } else {
        for (size_t row = 0; row < rows; ++row)
            memcpy(dst + row * pitch, src + row * pitch, line);
    }
    return 0;
}
