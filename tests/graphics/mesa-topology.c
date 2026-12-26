/* Test-only consumer for a pinned Mesa source tree. Including this translation
 * unit lets the host test call the same static parser as the i915 query path. */
#include "intel/dev/i915/intel_device_info.c"
#include <stdio.h>
#include <stdlib.h>

int main(int argc, char **argv)
{
    if (argc != 2)
        return 2;
    struct intel_device_info info = {0};
    unsigned id = strtoul(argv[1], NULL, 16);
    if (!intel_get_device_info_from_pci_id(id, &info) || (info.ver != 8 && info.ver != 9))
        return 1;

    struct drm_i915_query_topology_info *top = calloc(1, sizeof(*top) + 16);
    if (!top)
        return 1;
    unsigned width = info.ver == 8 ? 3 : 4;
    size_t bytes = sizeof(*top) + 4 + 3 * width;
    if (fread(top, 1, bytes, stdin) != bytes || getchar() != EOF ||
        top->flags || top->max_slices != 3 || top->max_subslices != width ||
        top->max_eus_per_subslice != 8 || top->subslice_offset != 1 ||
        top->subslice_stride != 1 || top->eu_offset != 4 || top->eu_stride != 1)
        return 1;
    update_from_topology(&info, top);
    free(top);

    /* Reconstruct the inventory through Mesa's accessors only. The
     * producer independently checks all enabled and disabled slots. */
    printf("%u %u %u %u\n", info.ver, info.num_slices,
           intel_device_info_subslice_total(&info), intel_device_info_eu_total(&info));
    for (unsigned s = 0; s < 3; s++) {
        printf("%u", (unsigned)intel_device_info_slice_available(&info, s));
        for (unsigned ss = 0; ss < width; ss++) {
            unsigned eus = 0;
            for (unsigned eu = 0; eu < 8; eu++)
                if (intel_device_info_eu_available(&info, s, ss, eu))
                    eus |= 1u << eu;
            printf(" %u %u", (unsigned)intel_device_info_subslice_available(&info, s, ss), eus);
        }
        putchar('\n');
    }
    return 0;
}
