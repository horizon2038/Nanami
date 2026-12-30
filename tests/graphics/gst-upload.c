/* Feed glupload CPU I420 buffers like WebKit's and read back every plane.
 * Point GST_PLUGIN_PATH_1_0 at the directory containing libgstopengl.so.
 * Use a separate registry to avoid a previously cached plugin selection.
 */
#include <gst/app/gstappsink.h>
#include <gst/app/gstappsrc.h>
#include <gst/gl/gstglcontext.h>
#include <gst/gl/gstglmemory.h>
#include <gst/gl/gstglsyncmeta.h>
#include <stdio.h>
#include <string.h>

typedef struct { GstAllocator parent; } FrameAllocator;
typedef struct { GstAllocatorClass parent; } FrameAllocatorClass;
G_DEFINE_TYPE(FrameAllocator, frame_allocator, GST_TYPE_ALLOCATOR)

static gpointer frame_map(GstMemory *memory, gsize size, GstMapFlags flags)
{
    (void)size;
    (void)flags;
    return memory + 1;
}

static void frame_unmap(GstMemory *memory)
{
    (void)memory;
}

static void frame_free(GstAllocator *allocator, GstMemory *memory)
{
    (void)allocator;
    g_free(memory);
}

static void frame_allocator_init(FrameAllocator *self)
{
    GstAllocator *allocator = GST_ALLOCATOR(self);
    allocator->mem_type = "FastMalloc";
    allocator->mem_map = frame_map;
    allocator->mem_unmap = frame_unmap;
}

static void frame_allocator_class_init(FrameAllocatorClass *type)
{
    GST_ALLOCATOR_CLASS(type)->free = frame_free;
}

enum layout { PACKED, SPLIT, SYSTEM, MIXED, LAYOUTS };

static GstBuffer *frame(GstAllocator *allocator, const GstVideoInfo *info,
                        enum layout layout, const guint8 *data)
{
    GstBuffer *buffer = gst_buffer_new();
    guint count = layout == SPLIT || layout == MIXED ? GST_VIDEO_INFO_N_PLANES(info) : 1;
    for (guint i = 0; i < count; i++) {
        gsize begin = GST_VIDEO_INFO_PLANE_OFFSET(info, i);
        gsize end = i + 1 == count ? GST_VIDEO_INFO_SIZE(info) : GST_VIDEO_INFO_PLANE_OFFSET(info, i + 1);
        gsize size = end - begin;
        GstMemory *memory;
        if (layout == SYSTEM || (layout == MIXED && i + 1 == count)) {
            gpointer copy = g_memdup2(data + begin, size);
            memory = gst_memory_new_wrapped(GST_MEMORY_FLAG_READONLY, copy, size, 0, size, copy, g_free);
        } else {
            memory = g_malloc0(sizeof(*memory) + size);
            gst_memory_init(memory, GST_MEMORY_FLAG_READONLY, allocator, NULL, size, 0, 0, size);
            memcpy(memory + 1, data + begin, size);
        }
        gst_buffer_append_memory(buffer, memory);
    }
    return buffer;
}

struct check {
    GstBuffer *buffer;
    const GstVideoInfo *info;
    const guint8 *data;
    gboolean fenced;
};

static void readback(GstGLContext *context, gpointer arg)
{
    struct check *check = arg;
    const GstVideoInfo *info = check->info;
    guint n = gst_buffer_n_memory(check->buffer);
    g_assert_cmpuint(n, ==, GST_VIDEO_INFO_N_PLANES(info));
    for (guint i = 0; i < n; i++) {
        GstMemory *memory = gst_buffer_peek_memory(check->buffer, i);
        g_assert_true(gst_is_gl_memory(memory));
        g_assert_true(GST_GL_BASE_MEMORY_CAST(memory)->context == context);
        g_assert_cmpint(!!GST_MEMORY_FLAG_IS_SET(memory, GST_GL_BASE_MEMORY_TRANSFER_NEED_UPLOAD),
                        ==, !check->fenced);
        GstMapInfo map;
        g_assert_true(gst_memory_map(memory, &map, GST_MAP_READ | GST_MAP_GL));
        GstGLMemory *plane = GST_GL_MEMORY_CAST(memory);
        gsize stride = GST_VIDEO_INFO_PLANE_STRIDE(info, i);
        gsize width = GST_VIDEO_INFO_COMP_WIDTH(info, i);
        guint height = GST_VIDEO_INFO_COMP_HEIGHT(info, i);
        g_assert_cmpuint(plane->tex_width, ==, width);
        guint8 *pixels = g_malloc0(GST_VIDEO_INFO_SIZE(info) * 4);
        g_assert_true(gst_gl_memory_read_pixels(plane, pixels));
        const guint8 *src = check->data + GST_VIDEO_INFO_PLANE_OFFSET(info, i);
        for (guint y = 0; y < height; y++)
            g_assert_cmpmem(pixels + y * stride, width, src + y * stride, width);
        g_free(pixels);
        gst_memory_unmap(memory, &map);
    }
}

static void run(GstAllocator *allocator, guint width, guint height)
{
    GError *error = NULL;
    GstElement *pipeline = gst_parse_launch(
        "appsrc name=in format=time ! glupload ! "
        "video/x-raw(memory:GLMemory),format=I420,texture-target=2D ! "
        "appsink name=out sync=false async=false", &error);
    g_assert_no_error(error);
    GstElement *in = gst_bin_get_by_name(GST_BIN(pipeline), "in");
    GstElement *out = gst_bin_get_by_name(GST_BIN(pipeline), "out");
    GstVideoInfo info;
    g_assert_true(gst_video_info_set_format(&info, GST_VIDEO_FORMAT_I420, width, height));
    info.fps_n = 60;
    info.fps_d = 1;
    GstCaps *caps = gst_video_info_to_caps(&info);
    gst_app_src_set_caps(GST_APP_SRC(in), caps);
    gst_caps_unref(caps);
    g_assert_cmpint(gst_element_set_state(pipeline, GST_STATE_PLAYING), !=, GST_STATE_CHANGE_FAILURE);

    /* Alternate layouts within one stream. A previous FastMalloc frame must
     * never opt an ordinary buffer into a different thread or fence policy. */
    guint8 *data = g_malloc(info.size);
    for (guint step = 0; step < 4 * LAYOUTS; step++) {
        enum layout layout = step % LAYOUTS;
        for (gsize j = 0; j < info.size; j++)
            data[j] = (j + (j >> 7) * 71 + step * 13) & 255;
        GstBuffer *buffer = frame(allocator, &info, layout, data);
        GstClockTime pts = gst_util_uint64_scale(step, GST_SECOND, 60);
        GST_BUFFER_PTS(buffer) = pts;
        GST_BUFFER_DURATION(buffer) = GST_SECOND / 60;
        g_assert_cmpint(gst_app_src_push_buffer(GST_APP_SRC(in), buffer), ==, GST_FLOW_OK);
        GstSample *sample = gst_app_sink_try_pull_sample(GST_APP_SINK(out), 5 * GST_SECOND);
        if (!sample) {
            GstBus *bus = gst_element_get_bus(pipeline);
            GstMessage *message = gst_bus_pop_filtered(bus, GST_MESSAGE_ERROR);
            if (message) {
                char *debug = NULL;
                gst_message_parse_error(message, &error, &debug);
                g_error("glupload failed at frame %u (%s) %s", step, error->message, debug ? debug : "");
            }
            g_error("glupload timed out at frame %u", step);
        }
        GstBuffer *result = gst_sample_get_buffer(sample);
        g_assert_cmpuint(GST_BUFFER_PTS(result), ==, pts);
        GstGLSyncMeta *sync = gst_buffer_get_gl_sync_meta(result);
        g_assert_nonnull(sync);
        struct check check = {result, &info, data, layout == PACKED || layout == SPLIT};
        g_assert_cmpint(!!sync->data, ==, check.fenced);
        gst_gl_sync_meta_wait_cpu(sync, sync->context);
        gst_gl_context_thread_add(sync->context, readback, &check);
        gst_sample_unref(sample);
    }
    g_free(data);
    gst_element_set_state(pipeline, GST_STATE_NULL);
    gst_object_unref(in);
    gst_object_unref(out);
    gst_object_unref(pipeline);
    printf("Verified %u frames at %ux%u\n", 4 * LAYOUTS, width, height);
}

int main(int argc, char **argv)
{
    gst_init(&argc, &argv);
    GstElementFactory *factory = gst_element_factory_find("glupload");
    g_assert_nonnull(factory);
    GstPlugin *plugin = gst_plugin_feature_get_plugin(GST_PLUGIN_FEATURE(factory));
    printf("Testing %s\n", gst_plugin_get_filename(plugin));
    gst_object_unref(plugin);
    gst_object_unref(factory);

    GstAllocator *allocator = g_object_new(frame_allocator_get_type(), NULL);
    run(allocator, 1920, 1080);
    run(allocator, 1280, 720);
    run(allocator, 126, 70);
    gst_object_unref(allocator);
    return 0;
}
