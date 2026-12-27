// Run the native Intel self-test workload through an explicit host ICD.
#include "probe.h"
#include <stdio.h>
#include <string.h>

int main(int argc, char **argv)
{
    if (argc != 2 || (strcmp(argv[1], "intel") && strcmp(argv[1], "lvp"))) {
        fprintf(stderr, "usage: VK_DRIVER_FILES=<one manifest> driver-probe intel|lvp\n");
        return 2;
    }
    struct nn_probe report;
    int result = nn_check_rendering(vkGetInstanceProcAddr, &report);
    printf("phase=%u result=%d vendor=%04x pci=%04x type=%u pixels=%u bad=%u expected=%08x actual=%08x\n",
           report.phase, result, report.vendor, report.pci, report.type, report.checked,
           report.bad_index, report.expected, report.actual);
    if (result || report.phase != 10 || report.checked != 256 * 256)
        return 1;
    if (!strcmp(argv[1], "intel"))
        return !(report.type == VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU && report.vendor == 0x8086);
    return report.type != VK_PHYSICAL_DEVICE_TYPE_CPU;
}
