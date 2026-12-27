// Verify what the X server stored after presentation, independently of
// the rendering API's readback. The test uses the stock XRGB8888 visual.
#pragma once
#include <stdint.h>
#include <stdio.h>
#include <string.h>

static int check_x11_pixels(const void *data, uint32_t side, size_t stride) {
    unsigned wrong = 0, black = 0, checked = 0;
    for (uint32_t y = 0; y < side; ++y) {
        for (uint32_t x = 0; x < side; ++x) {
            if (x + y + 1 == side) continue; // Both raster edge rules are valid.
            uint32_t expected = x + y + 1 < side ? 0x00ff00 : 0xff0000;
            uint32_t value;
            memcpy(&value, (const unsigned char *)data + y * stride + x * sizeof(value), sizeof(value));
            value &= 0xffffff;
            ++checked;
            black += value == 0;
            if (value != expected) {
                if (!wrong)
                    fprintf(stderr, "X11 at (%u,%u) expected %#x, got %#x\n", x, y, expected, value);
                ++wrong;
            }
        }
    }
    printf("X11 window pixels checked=%u mismatches=%u black=%u\n", checked, wrong, black);
    return wrong == 0;
}
