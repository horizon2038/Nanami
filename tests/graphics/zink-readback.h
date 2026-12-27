// Compare synchronous readback with a fixed-size ring of pixel pack
// buffers. A distinct background for each frame detects stale contents.
enum { DEPTH = 4 };

static void verify_readback(const uint32_t *data, unsigned frame, int windowed) {
    unsigned background = 0xff0000ffu | ((frame & 255u) << 16);
    for (unsigned i = 0; i < SIDE * SIDE; ++i) {
        unsigned row = i / SIDE;
        unsigned sum = i % SIDE + (windowed ? SIDE - 1 - row : row) + 1;
        if (sum == SIDE) continue;
        if (data[i] != (sum < SIDE ? 0xff00ff00 : background)) {
            fprintf(stderr, "Frame %u unexpected pixel %u = %#x\n", frame, i, data[i]);
            exit(EXIT_FAILURE);
        }
    }
}

static void consume_pack_buffer(GLuint buffer, unsigned frame) {
    glBindBuffer(GL_PIXEL_PACK_BUFFER, buffer);
    const uint32_t *data = glMapBufferRange(GL_PIXEL_PACK_BUFFER, 0, sizeof(pixels), GL_MAP_READ_BIT);
    check(data != NULL, "glMapBufferRange");
    verify_readback(data, frame, 0);
    check(glUnmapBuffer(GL_PIXEL_PACK_BUFFER), "glUnmapBuffer");
}

// Time the entire workload including verification and draining the
// outstanding reads. A blocking map is needed only when reusing a slot.
static uint64_t measure_readback(const GLuint *buffers, unsigned first, unsigned count) {
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    uint64_t start = now_ns();
    for (unsigned i = 0; i < count; i++) {
        unsigned frame = first + i;
        if (buffers && i >= DEPTH)
            consume_pack_buffer(buffers[i % DEPTH], frame - DEPTH);
        glClearColor(1, 0, (frame & 255u) / 255.0f, 1);
        glClear(GL_COLOR_BUFFER_BIT);
        glDrawArrays(GL_TRIANGLES, 0, 3);
        if (buffers)
            glBindBuffer(GL_PIXEL_PACK_BUFFER, buffers[i % DEPTH]);
        glReadPixels(0, 0, SIDE, SIDE, GL_RGBA, GL_UNSIGNED_BYTE, buffers ? NULL : pixels);
        if (!buffers)
            verify_readback(pixels, frame, 0);
    }
    if (buffers) {
        for (unsigned i = count > DEPTH ? count - DEPTH : 0; i < count; i++)
            consume_pack_buffer(buffers[i % DEPTH], first + i);
        glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    }
    check(glGetError() == GL_NO_ERROR, "readback benchmark");
    return now_ns() - start;
}

// Read a group directly from one persistent coherent mapping. The
// client must wait for all writes in the group before reading any byte.
static uint64_t measure_persistent(GLuint buffer, const uint32_t *mapping,
                                   unsigned first, unsigned count) {
    check(count % DEPTH == 0, "whole readback groups");
    glBindBuffer(GL_PIXEL_PACK_BUFFER, buffer);
    uint64_t start = now_ns();
    for (unsigned i = 0; i < count; i += DEPTH) {
        for (unsigned j = 0; j < DEPTH; ++j) {
            glClearColor(1, 0, ((first + i + j) & 255u) / 255.0f, 1);
            glClear(GL_COLOR_BUFFER_BIT);
            glDrawArrays(GL_TRIANGLES, 0, 3);
            glReadPixels(0, 0, SIDE, SIDE, GL_RGBA, GL_UNSIGNED_BYTE, (void *)(j * sizeof(pixels)));
        }
        GLsync fence = glFenceSync(GL_SYNC_GPU_COMMANDS_COMPLETE, 0);
        check(fence != NULL, "glFenceSync");
        GLenum result = glClientWaitSync(fence, GL_SYNC_FLUSH_COMMANDS_BIT, 3000000000ull);
        check(result == GL_ALREADY_SIGNALED || result == GL_CONDITION_SATISFIED, "readback wait");
        glDeleteSync(fence);
        for (unsigned j = 0; j < DEPTH; ++j)
            verify_readback(mapping + j * SIDE * SIDE, first + i + j, 0);
    }
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    check(glGetError() == GL_NO_ERROR, "persistent readback");
    return now_ns() - start;
}

static void compare_readback(void) {
    GLuint buffers[DEPTH];
    glDisable(GL_DITHER);
    glGenBuffers(DEPTH, buffers);
    for (unsigned i = 0; i < DEPTH; ++i) {
        glBindBuffer(GL_PIXEL_PACK_BUFFER, buffers[i]);
        glBufferData(GL_PIXEL_PACK_BUFFER, sizeof(pixels), NULL, GL_STREAM_READ);
    }
    GLint major, minor;
    glGetIntegerv(GL_MAJOR_VERSION, &major);
    glGetIntegerv(GL_MINOR_VERSION, &minor);
    check(major > 4 || (major == 4 && minor >= 4), "OpenGL 4.4 persistent mapping");
    GLuint shared;
    glGenBuffers(1, &shared);
    glBindBuffer(GL_PIXEL_PACK_BUFFER, shared);
    GLbitfield flags = GL_MAP_READ_BIT | GL_MAP_PERSISTENT_BIT | GL_MAP_COHERENT_BIT;
    PFNGLBUFFERSTORAGEPROC store = (PFNGLBUFFERSTORAGEPROC)eglGetProcAddress("glBufferStorage");
    check(store != NULL, "glBufferStorage");
    store(GL_PIXEL_PACK_BUFFER, DEPTH * sizeof(pixels), NULL, flags);
    const uint32_t *mapping = glMapBufferRange(GL_PIXEL_PACK_BUFFER, 0, DEPTH * sizeof(pixels), flags);
    check(mapping != NULL, "persistent map");
    measure_readback(NULL, 0, DEPTH);
    measure_readback(buffers, DEPTH, DEPTH);
    measure_persistent(shared, mapping, 2 * DEPTH, DEPTH);
    uint64_t times[6];
    for (unsigned pass = 0; pass < 6; pass++) {
        unsigned first = 3 * DEPTH + pass * FRAMES;
        if (pass == 2 || pass == 3)
            times[pass] = measure_persistent(shared, mapping, first, FRAMES);
        else
            times[pass] = measure_readback(pass == 1 || pass == 4 ? buffers : NULL, first, FRAMES);
    }
    glBindBuffer(GL_PIXEL_PACK_BUFFER, shared);
    check(glUnmapBuffer(GL_PIXEL_PACK_BUFFER), "persistent unmap");
    glBindBuffer(GL_PIXEL_PACK_BUFFER, 0);
    glDeleteBuffers(1, &shared);
    glDeleteBuffers(DEPTH, buffers);
    printf("readback ns/frame immediate=%llu,%llu pbo%u=%llu,%llu\n"
           "persistent%u=%llu,%llu\n",
           (unsigned long long)(times[0] / FRAMES), (unsigned long long)(times[5] / FRAMES),
           DEPTH, (unsigned long long)(times[1] / FRAMES), (unsigned long long)(times[4] / FRAMES),
           DEPTH, (unsigned long long)(times[2] / FRAMES), (unsigned long long)(times[3] / FRAMES));
}
