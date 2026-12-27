const struct nn_physical *p = nn_physical();
   if (!p || p->revision == UINT8_MAX || (p->generation != 8 && p->generation != 9) ||
       !intel_device_info_init_common(p->device, false, devinfo) ||
       devinfo->ver != p->generation || devinfo->ver < min_ver ||
       (max_ver > 0 && devinfo->ver > max_ver) ||
       !devinfo->has_llc || devinfo->has_local_mem || !nn_topology(devinfo, p))
      return false;

   devinfo->pci_domain = p->address >> 32;
   devinfo->pci_bus = p->address >> 16;
   devinfo->pci_dev = p->address >> 8;
   devinfo->pci_func = p->address;
   devinfo->pci_device_id = p->device;
   devinfo->pci_revision_id = p->revision;
   devinfo->revision = p->revision;
   devinfo->timestamp_frequency = p->timestamp_hz;
   devinfo->kmd_type = INTEL_KMD_TYPE_I915;
   devinfo->no_hw = false;
   /* A Resident owns a private four-level PPGTT and a single RCS context. */
   devinfo->has_context_isolation = true;
   devinfo->gtt_size = UINT64_C(1) << 48;
   devinfo->mem_alignment = 4096;
   devinfo->mem.sram.mappable.size = p->budget;
   devinfo->mem.sram.mappable.free = p->budget;
   devinfo->engine_class_supported_count[INTEL_ENGINE_CLASS_RENDER] = 1;

   intel_device_info_update_cs_workgroup_threads(devinfo);
   init_max_scratch_ids(devinfo);
   devinfo->engine_class_prefetch[INTEL_ENGINE_CLASS_RENDER] =
      intel_device_info_calc_engine_prefetch(devinfo, INTEL_ENGINE_CLASS_RENDER);
   intel_device_info_init_was(devinfo);
   intel_device_info_apply_workarounds(devinfo);
   return true;
