/* FreeBSD amd64, linked against just the virtio ICD. Exercise libdrm's
 * normal discovery path and verify the real Vulkan render + compute output. */
#include <sys/types.h>
#include <sys/param.h>
#include <sys/ioctl.h>
#include <sys/pciio.h>
#include <fcntl.h>
#include <stdio.h>
#include <unistd.h>
#include <xf86drm.h>
#include "probe.h"

_Static_assert(PCIOCGETCONF == 0xc0307005 && sizeof(struct pci_match_conf) == 56 &&
               sizeof(struct pci_conf) == 48, "FreeBSD amd64 PCI ABI");
extern PFN_vkVoidFunction vk_icdGetInstanceProcAddr(VkInstance, const char *);

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    int master = open("/dev/dri/card0", O_RDWR | O_CLOEXEC);
    if (master < 0 || ioctl(master, _IO('N', 0x76), 0)) {
        perror("FreeBSD GPU service");
        return 1;
    }

    drmDevicePtr devices[8];
    int count = drmGetDevices2(0, devices, 8);
    int paired = 0;
    for (int i = 0; i < count; ++i) {
        const int nodes = (1 << DRM_NODE_PRIMARY) | (1 << DRM_NODE_RENDER);
        drmDevicePtr d = devices[i];
        if ((d->available_nodes & nodes) == nodes && d->bustype == DRM_BUS_PCI &&
            d->deviceinfo.pci->vendor_id == 0x1af4 && d->deviceinfo.pci->device_id == 0x1050)
            ++paired;
    }
    if (count > 0)
        drmFreeDevices(devices, count);
    printf("FreeBSD libdrm devices=%d virtgpu=%d\n", count, paired);
    if (paired != 1)
        return 2;

    struct nn_probe report;
    int result = nn_check_rendering(vk_icdGetInstanceProcAddr, &report);
    close(master);
    printf("FreeBSD Venus phase=%u status=%d vendor=%04x pci=%04x type=%u checked=%u\n",
           report.phase, result, report.vendor, report.pci, report.type, report.checked);
    if (result || report.vendor != 0x8086 || !report.pci ||
        report.type != VK_PHYSICAL_DEVICE_TYPE_INTEGRATED_GPU || report.checked != 256 * 256) {
        fprintf(stderr, "FreeBSD readback index=%u expected=%08x actual=%08x\n",
                report.bad_index, report.expected, report.actual);
        return 3;
    }
    puts("PASS FreeBSD Venus Intel triangle+compute");
    return 0;
}
