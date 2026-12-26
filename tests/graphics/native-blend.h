// Independent channel arithmetic, including the upper byte of the pixel.
static uint32_t reference_blend(uint32_t dst, uint32_t src, uint32_t opacity) {
    if (opacity == 255) return src;
    uint32_t result = dst & 0xff000000;
    for (unsigned i = 0; i < 24; i += 8) {
        unsigned fg = (src >> i) & 255;
        unsigned bg = (dst >> i) & 255;
        result |= ((fg * opacity + bg * (255 - opacity) + 127) / 255) << i;
    }
    return result;
}

struct blend_test {
    const struct nn_venus_device *session;
    struct nn_report *report;
};

// Compare worker time for identical packed input, including one queue
// submission and fence in each case. Producer packing and consumer
// verification are outside both intervals. Fill the final page exactly.
static int test_mapped_blend(struct nn_venus_compositor *ctx, struct blend_test *test) {
    enum {
        HEADER = 6, LAYERS = 4, PAGE = 4096, WORDS = PAGE / 4,
        PAGES = FRAME_BYTES / PAGE, COUNT = (FRAME_BYTES / 4 - HEADER) / (LAYERS + 1),
    };
    _Static_assert((COUNT * (LAYERS + 1) + HEADER) * 4 == FRAME_BYTES, "last word");
    uint32_t *page[PAGES];
    for (size_t i = 0; i < PAGES; ++i) {
        page[i] = nn_venus_compositor_page(ctx, i, HEADER * 4);
        if (!page[i]) return 91;
    }
    if (nn_venus_compositor_page(ctx, PAGES, HEADER * 4) ||
        nn_venus_compositor_page(ctx, 0, 0) ||
        nn_venus_blend_mapped(ctx, LAYERS, COUNT + 1, 0, NULL) == VK_SUCCESS ||
        nn_venus_blend_mapped(ctx, 0, COUNT, 0, NULL) == VK_SUCCESS) return 92;
    static uint32_t planes[LAYERS + 1][COUNT], expected[COUNT];
    struct nn_venus_plane span[LAYERS + 1];
    for (unsigned i = 0; i <= LAYERS; ++i)
        span[i] = (struct nn_venus_plane){planes[i], sizeof(planes[i]), sizeof(planes[i])};

    const uint32_t opacity = 0xc0117f40;
    for (unsigned pass = 0; pass < 32; ++pass) {
        bool mapped = pass % 4 == 1 || pass % 4 == 2;
        for (unsigned x = 0; x < COUNT; ++x) {
            uint32_t value = 0;
            for (unsigned i = 0; i <= LAYERS; ++i) {
                uint32_t color = (x + pass / 4 * COUNT + i * 0x13579u) * 0xa971b8dfu;
                planes[i][x] = color;
                if (mapped) {
                    size_t word = HEADER + i * COUNT + x;
                    page[word / WORDS][word % WORDS] = color;
                }
                value = i ? reference_blend(value, color, (opacity >> ((i - 1) * 8)) & 255) : color;
            }
            expected[x] = value;
        }
        uint64_t start = nn_venus_now(test->session);
        VkResult result = mapped
            ? nn_venus_blend_mapped(ctx, LAYERS, COUNT, opacity, NULL)
            : nn_venus_blend_layers(ctx, span[0], &span[1], LAYERS, COUNT, 1, opacity, NULL);
        uint64_t end = nn_venus_now(test->session);
        if (result != VK_SUCCESS || !start || end <= start) return 93;
        for (unsigned x = 0; x < COUNT; ++x) {
            size_t word = HEADER + x;
            uint32_t pixel = mapped ? page[word / WORDS][word % WORDS] : planes[0][x];
            if (pixel != expected[x]) return 94;
        }
        // Neither dispatch may disturb source data, even the final word.
        for (unsigned i = 1; i <= LAYERS; ++i)
            for (unsigned x = 0; x < COUNT; ++x) {
                size_t word = HEADER + i * COUNT + x;
                if (page[word / WORDS][word % WORDS] != planes[i][x]) return 95;
            }
        test->report->plane_ns[mapped] += end - start;
        test->report->plane_pixels += COUNT;
    }
    return 0;
}

static int test_blend(struct nn_venus_compositor *ctx, void *data) {
    struct blend_test *test = data;
    struct nn_report *report = test->report;
    enum { WIDTH = 257, HEIGHT = 13, INPUT = WIDTH + 3, OUTPUT = WIDTH + 7 };
    // Deliberately different pitches and offsets. These fixtures are private
    // to the single native smoke process and span several staging aliases.
    static uint32_t src[HEIGHT][INPUT], dst[HEIGHT][OUTPUT];
    struct nn_venus_plane source = {&src[0][2], sizeof(src) - 8, sizeof(src[0])};
    struct nn_venus_plane target = {&dst[0][3], sizeof(dst) - 12, sizeof(dst[0])};
    struct nn_venus_plane invalid = source;
    invalid.bytes = (HEIGHT - 1) * source.pitch + WIDTH * 4 - 1;
    if (nn_venus_blend(ctx, target, invalid, WIDTH, HEIGHT, 128) == VK_SUCCESS ||
        nn_venus_blend(ctx, target, source, 0, HEIGHT, 128) == VK_SUCCESS ||
        nn_venus_blend(ctx, target, source, UINT32_MAX, UINT32_MAX, 128) == VK_SUCCESS)
        return 78;
    invalid = target;
    invalid.pitch = SIZE_MAX;
    if (nn_venus_blend(ctx, invalid, source, WIDTH, HEIGHT, 128) == VK_SUCCESS) return 79;

    const uint8_t alphas[] = {0, 1, 63, 127, 128, 192, 254, 255};
    for (unsigned frame = 0; frame < 32; ++frame) {
        unsigned alpha = alphas[frame % sizeof(alphas)];
        uint32_t seed = (frame + 1) * 0xa971b8dfu;
        for (unsigned y = 0; y < HEIGHT; ++y) {
            for (unsigned x = 0; x < INPUT; ++x)
                src[y][x] = seed ^ ((y * INPUT + x) * 0x14cfe91du);
            for (unsigned x = 0; x < OUTPUT; ++x)
                dst[y][x] = seed + (y * OUTPUT + x) * 0xf31b6a73u;
        }
        uint64_t start = nn_venus_now(test->session);
        if (nn_venus_blend(ctx, target, source, WIDTH, HEIGHT, alpha) != VK_SUCCESS)
            return 80;
        uint64_t finish = nn_venus_now(test->session);
        if (!start || finish <= start) return 81;
        report->blend_ns += finish - start;
        for (unsigned y = 0; y < HEIGHT; ++y) {
            for (unsigned x = 0; x < OUTPUT; ++x) {
                uint32_t expected = seed + (y * OUTPUT + x) * 0xf31b6a73u;
                if (x >= 3 && x < 3 + WIDTH) {
                    expected = reference_blend(expected, src[y][x - 1], alpha);
                    ++report->pixels;
                }
                if (dst[y][x] != expected) return 82;
            }
        }
        ++report->blends;
    }
    // Repeat with a different horizontal origin for each layer. This checks
    // z-order, per-layer rounding and the short final compute workgroup.
    struct nn_venus_plane inputs[4];
    for (unsigned i = 0; i < 4; ++i)
        inputs[i] = (struct nn_venus_plane){&src[0][i], sizeof(src) - i * 4, sizeof(src[0])};
    if (nn_venus_blend_layers(ctx, target, inputs, 0, WIDTH, HEIGHT, 0, NULL) == VK_SUCCESS ||
        nn_venus_blend_layers(ctx, target, inputs, 5, WIDTH, HEIGHT, 0, NULL) == VK_SUCCESS)
        return 83;
    static uint32_t expected[HEIGHT][OUTPUT];
    for (unsigned layers = 2; layers <= 4; ++layers) {
        uint32_t opacity = 0xc0117f40;
        for (unsigned y = 0; y < HEIGHT; ++y)
            for (unsigned x = 0; x < OUTPUT; ++x) {
                uint32_t pixel = dst[y][x];
                if (x >= 3 && x < 3 + WIDTH) {
                    for (unsigned i = 0; i < layers; ++i)
                        pixel = reference_blend(pixel, src[y][x - 3 + i], (opacity >> (8 * i)) & 255);
                    ++report->pixels;
                }
                expected[y][x] = pixel;
            }
        uint64_t start = nn_venus_now(test->session);
        if (nn_venus_blend_layers(ctx, target, inputs, layers, WIDTH, HEIGHT, opacity, NULL))
            return 84;
        uint64_t end = nn_venus_now(test->session);
        if (!start || end <= start) return 85;
        report->blend_ns += end - start;
        for (unsigned y = 0; y < HEIGHT; ++y)
            for (unsigned x = 0; x < OUTPUT; ++x)
                if (dst[y][x] != expected[y][x]) return 86;
        ++report->blends;
    }
    return test_mapped_blend(ctx, test);
}
