/* Imported VirtGPU RAM with a real DMA-BUF reservation. Only supervisor
 * completion wakes the KMS client. Do not wait on the worker in this path. */
static uint32_t kms_property(int fd, uint32_t object, uint32_t type, const char *name) {
    uint32_t keys[32];
    uint64_t values[32];
    struct drm_mode_obj_get_properties props = {
        .obj_id = object, .obj_type = type, .count_props = 32,
        .props_ptr = (uintptr_t)keys, .prop_values_ptr = (uintptr_t)values,
    };
    CHECK(!ioctl(fd, DRM_IOCTL_MODE_OBJ_GETPROPERTIES, &props));
    CHECK(props.count_props <= 32);
    for (uint32_t i = 0; i < props.count_props; ++i) {
        struct drm_mode_get_property p = {.prop_id = keys[i]};
        CHECK(!ioctl(fd, DRM_IOCTL_MODE_GETPROPERTY, &p));
        if (!strcmp(p.name, name)) return p.prop_id;
    }
    fprintf(stderr, "Missing property %s\n", name);
    exit(EXIT_FAILURE);
}

static uint64_t kms_signal_time(int fd) {
    struct sync_file_info info = {0};
    CHECK(!ioctl(fd, SYNC_IOC_FILE_INFO, &info));
    CHECK(info.status == 1 && info.num_fences);
    struct sync_fence_info *items = calloc(info.num_fences, sizeof(*items));
    CHECK(items);
    info.sync_fence_info = (uintptr_t)items;
    CHECK(!ioctl(fd, SYNC_IOC_FILE_INFO, &info));
    uint64_t last = 0;
    for (unsigned i = 0; i < info.num_fences; ++i) {
        CHECK(items[i].status == 1 && items[i].timestamp_ns);
        if (items[i].timestamp_ns > last) last = items[i].timestamp_ns;
    }
    free(items);
    return last;
}

static void transfer_flip(int render) {
    int fd = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    CHECK(fd >= 0);
    uint32_t crtc = 0, monitor = 0, plane = 0;
    struct drm_mode_card_res resources = {
        .count_crtcs = 1, .crtc_id_ptr = (uintptr_t)&crtc,
        .count_connectors = 1, .connector_id_ptr = (uintptr_t)&monitor,
    };
    CHECK(!ioctl(fd, DRM_IOCTL_MODE_GETRESOURCES, &resources));
    struct drm_mode_modeinfo mode;
    struct drm_mode_get_connector connector = {
        .connector_id = monitor, .count_modes = 1, .modes_ptr = (uintptr_t)&mode,
    };
    CHECK(!ioctl(fd, DRM_IOCTL_MODE_GETCONNECTOR, &connector));
    CHECK(connector.count_modes == 1 && mode.hdisplay && mode.vdisplay);
    uint32_t stride = (mode.hdisplay * 4u + 63u) & ~63u;
    uint32_t bytes = stride * mode.vdisplay;
    struct drm_virtgpu_resource_create create = {
        .target = 2, .format = 1, .bind = 1 << 3,
        .width = mode.hdisplay, .height = mode.vdisplay, .depth = 1, .array_size = 1,
        .size = bytes, .stride = stride,
    };
    CHECK(!ioctl(render, DRM_IOCTL_VIRTGPU_RESOURCE_CREATE, &create));
    struct drm_virtgpu_map map = {.handle = create.bo_handle};
    CHECK(!ioctl(render, DRM_IOCTL_VIRTGPU_MAP, &map));
    uint8_t *ram = mmap(NULL, bytes, PROT_READ | PROT_WRITE, MAP_SHARED, render, map.offset);
    CHECK(ram != MAP_FAILED);
    memset(ram, 0, bytes);
    struct drm_prime_handle prime = {.handle = create.bo_handle, .flags = DRM_CLOEXEC | DRM_RDWR};
    CHECK(!ioctl(render, DRM_IOCTL_PRIME_HANDLE_TO_FD, &prime));
    struct drm_prime_handle imported = {.fd = prime.fd};
    CHECK(!ioctl(fd, DRM_IOCTL_PRIME_FD_TO_HANDLE, &imported));
    struct drm_mode_fb_cmd fb = {
        .handle = imported.handle, .width = mode.hdisplay, .height = mode.vdisplay,
        .pitch = stride, .bpp = 32, .depth = 24,
    };
    CHECK(!ioctl(fd, DRM_IOCTL_MODE_ADDFB, &fb));
    struct drm_mode_crtc state = {
        .set_connectors_ptr = (uintptr_t)&monitor, .count_connectors = 1,
        .crtc_id = crtc, .fb_id = fb.fb_id, .mode_valid = 1, .mode = mode,
    };
    CHECK(!ioctl(fd, DRM_IOCTL_MODE_SETCRTC, &state));
    struct drm_set_client_cap cap = {.capability = DRM_CLIENT_CAP_ATOMIC, .value = 1};
    CHECK(!ioctl(fd, DRM_IOCTL_SET_CLIENT_CAP, &cap));
    struct drm_mode_get_plane_res planes = {.count_planes = 1, .plane_id_ptr = (uintptr_t)&plane};
    CHECK(!ioctl(fd, DRM_IOCTL_MODE_GETPLANERESOURCES, &planes));
    CHECK(planes.count_planes == 1 && plane);
    uint32_t objects[] = {crtc, plane}, counts[] = {1, 2};
    uint32_t keys[] = {
        kms_property(fd, crtc, DRM_MODE_OBJECT_CRTC, "OUT_FENCE_PTR"),
        kms_property(fd, plane, DRM_MODE_OBJECT_PLANE, "FB_ID"),
        kms_property(fd, plane, DRM_MODE_OBJECT_PLANE, "IN_FENCE_FD"),
    };
    int output = -1;
    uint64_t values[] = {(uintptr_t)&output, fb.fb_id, UINT64_MAX};
    struct drm_mode_atomic commit = {
        .count_objs = 2, .objs_ptr = (uintptr_t)objects, .count_props_ptr = (uintptr_t)counts,
        .props_ptr = (uintptr_t)keys, .prop_values_ptr = (uintptr_t)values,
    };
    struct drm_virtgpu_3d_transfer_to_host upload = {
        .bo_handle = create.bo_handle, .box = {.w = mode.hdisplay, .h = mode.vdisplay, .d = 1},
    };
    struct drm_virtgpu_3d_transfer_from_host download = {
        .bo_handle = create.bo_handle, .box = upload.box,
    };
    struct drm_virtgpu_3d_wait wait = {.handle = create.bo_handle};
    enum { SAMPLES = 8, ATOMIC_PATHS = 4, MODESET = 4, FLIP, DIRTY, PATHS };
    unsigned pending[PATHS] = {0}, deferred[PATHS] = {0};
    uint64_t elapsed[PATHS] = {0};
    struct drm_mode_crtc_page_flip legacy = {
        .crtc_id = crtc, .fb_id = fb.fb_id, .flags = DRM_MODE_PAGE_FLIP_EVENT,
    };
    uint16_t clip[] = {0, 0, mode.hdisplay, mode.vdisplay};
    struct drm_mode_fb_dirty_cmd dirty = {
        .fb_id = fb.fb_id, .num_clips = 1, .clips_ptr = (uintptr_t)clip,
    };
    for (unsigned i = 0; i < PATHS * SAMPLES; ++i) {
        const unsigned atomic = i < ATOMIC_PATHS * SAMPLES;
        if (i == ATOMIC_PATHS * SAMPLES) {
            cap.value = 0;
            CHECK(!ioctl(fd, DRM_IOCTL_SET_CLIENT_CAP, &cap));
        }
        const unsigned path = atomic ? i % ATOMIC_PATHS :
            MODESET + (i - ATOMIC_PATHS * SAMPLES) % (PATHS - ATOMIC_PATHS);
        const unsigned explicit = path & 1, nonblock = atomic && (path & 2);
        commit.flags = DRM_MODE_PAGE_FLIP_EVENT | (nonblock ? DRM_MODE_ATOMIC_NONBLOCK : 0);
        commit.user_data = legacy.user_data = 1 + i;
        const unsigned color = 0x20 + i;
        memset(ram, color, bytes);
        CHECK(!ioctl(render, DRM_IOCTL_VIRTGPU_TRANSFER_TO_HOST, &upload));
        CHECK(!ioctl(render, DRM_IOCTL_VIRTGPU_WAIT, &wait));
        memset(ram, 0, bytes);
        for (unsigned j = 0; j < 8; ++j)
            CHECK(!ioctl(render, DRM_IOCTL_VIRTGPU_TRANSFER_FROM_HOST, &download));
        struct dma_buf_export_sync_file acquired = {.flags = DMA_BUF_SYNC_READ, .fd = -1};
        CHECK(!ioctl(prime.fd, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &acquired));
        values[2] = explicit ? (uint64_t)acquired.fd : UINT64_MAX;
        output = -1;
        uint64_t before = now();
        switch (path) {
        case MODESET: CHECK(!ioctl(fd, DRM_IOCTL_MODE_SETCRTC, &state)); break;
        case FLIP: CHECK(!ioctl(fd, DRM_IOCTL_MODE_PAGE_FLIP, &legacy)); break;
        case DIRTY: CHECK(!ioctl(fd, DRM_IOCTL_MODE_DIRTYFB, &dirty)); break;
        default: CHECK(!ioctl(fd, DRM_IOCTL_MODE_ATOMIC, &commit)); break;
        }
        uint64_t returned = now();
        uint64_t published = returned;
        if (atomic) {
            CHECK(output >= 0 && (fcntl(output, F_GETFD) & FD_CLOEXEC));
            struct drm_syncobj_create sync = {0};
            int counter = -1;
            struct dma_buf_export_sync_file writable = {.flags = DMA_BUF_SYNC_WRITE, .fd = -1};
            if (nonblock) {
                CHECK(!ioctl(prime.fd, DMA_BUF_IOCTL_EXPORT_SYNC_FILE, &writable));
                CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_CREATE, &sync));
                struct drm_syncobj_handle imported_sync = {
                    .handle = sync.handle, .fd = output,
                    .flags = DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE,
                };
                CHECK(!ioctl(fd, DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, &imported_sync));
                counter = arm_event(fd, sync.handle, 0, 0);
            }
            struct pollfd completed = {.fd = output, .events = POLLIN};
            int result = poll(&completed, 1, 5000);
            if (result != 1 || completed.revents != POLLIN) {
                fprintf(stderr, "KMS flip %u poll=%d revents=%#x errno=%d\n",
                        i, result, completed.revents, result < 0 ? errno : 0);
                exit(EXIT_FAILURE);
            }
            if (nonblock) {
                consume_event(counter);
                destroy(fd, sync.handle);
            }
            published = kms_signal_time(output);
            if (nonblock) {
                CHECK(kms_signal_time(writable.fd) == published);
                CHECK(!close(writable.fd));
            }
            CHECK(!close(output));
        }
        uint64_t ready = kms_signal_time(acquired.fd);
        CHECK(published >= ready);
        pending[path] += ready > before;
        deferred[path] += published > returned;
        elapsed[path] += returned - before;
        if (atomic || path == FLIP) {
            struct drm_event_vblank flip;
            CHECK(read(fd, &flip, sizeof(flip)) == sizeof(flip));
            CHECK(flip.base.type == DRM_EVENT_FLIP_COMPLETE && flip.base.length == sizeof(flip));
            CHECK(flip.user_data == commit.user_data && flip.crtc_id == crtc);
        }
        CHECK(!close(acquired.fd));
        for (uint32_t y = 0; y < mode.vdisplay; ++y)
            for (uint32_t x = 0; x < mode.hdisplay * 4u; ++x)
                CHECK(ram[y * stride + x] == color);
    }
    for (unsigned path = 0; path < ATOMIC_PATHS; ++path)
        printf("KMS %s %s n=%u pending=%u deferred=%u ioctl-ns=%llu\n",
               path & 2 ? "async" : "sync", path & 1 ? "explicit" : "implicit",
               SAMPLES, pending[path], deferred[path], (unsigned long long)(elapsed[path] / SAMPLES));
    const char *names[] = {"SETCRTC", "PAGE_FLIP", "DIRTYFB"};
    for (unsigned path = MODESET; path < PATHS; ++path)
        printf("KMS %s n=%u pending=%u ioctl-ns=%llu\n", names[path - MODESET],
               SAMPLES, pending[path], (unsigned long long)(elapsed[path] / SAMPLES));
    CHECK(!ioctl(fd, DRM_IOCTL_MODE_RMFB, &fb.fb_id));
    CHECK(!close(fd) && !close(prime.fd));
    CHECK(!munmap(ram, bytes));
    struct drm_gem_close release = {.handle = create.bo_handle};
    CHECK(!ioctl(render, DRM_IOCTL_GEM_CLOSE, &release));
}
