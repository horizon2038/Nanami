
int nn_topology(struct intel_device_info *devinfo, const struct nn_physical *p)
{
   const struct drm_i915_query_topology_info *top = (const void *)p->topology;
   const uint32_t width = devinfo->ver == 8 ? 3 : 4;
   if (top->flags || top->max_slices != 3 || top->max_subslices != width ||
       top->max_eus_per_subslice != 8 || top->subslice_offset != 1 ||
       top->subslice_stride != 1 || top->eu_offset != 4 || top->eu_stride != 1 ||
       !top->data[0] || top->data[0] > 7)
      return 0;
   for (unsigned i = 0; i < 3; ++i) {
      const uint32_t mask = top->data[1 + i];
      if (!!mask != !!(top->data[0] & (1u << i)) || (mask >> width))
         return 0;
      for (unsigned j = 0; j < width; ++j)
         if (!!top->data[4 + i * width + j] != !!(mask & (1u << j)))
            return 0;
   }
   update_from_topology(devinfo, top);
   return intel_device_info_eu_total(devinfo) != 0;
}
