#pragma once
#include "nanami_venus.h"

enum { SIDE = 256, FRAME_BYTES = SIDE * SIDE * 4, FRAME_COUNT = 64 };

struct nn_report {
    uint32_t version, api, vendor, device, type;
    char name[VK_MAX_PHYSICAL_DEVICE_NAME_SIZE];
    uint32_t samples;
    uint64_t single_ns, batched_ns;
    uint32_t family, verified;
    uint64_t map_ns, submit_ns;
    uint32_t frames, checked;
    uint64_t render_ns;
    uint32_t presented, images;
    uint64_t present_ns;
    uint32_t blends, pixels;
    uint64_t blend_ns;
    struct nn_venus_info info;
    uint64_t plane_ns[2], plane_pixels;
};

int present_frames(const struct nn_venus_device *session, struct nn_report *report, VkImage source);
