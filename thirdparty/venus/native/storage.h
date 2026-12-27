#pragma once

struct storage_bindings {
    struct nn_object set_layout_id;
    VkDescriptorSetLayout set_layout;
    struct nn_object pool_id;
    VkDescriptorPool pool;
    struct nn_object set_id;
    VkDescriptorSet set;
    struct nn_object layout_id;
    VkPipelineLayout layout;
};

static int bind_storage(struct stream *s, VkDevice device, VkBuffer out, VkDeviceSize bytes,
                        struct storage_bindings *bindings) {
#define RESERVE(type, name) \
    bindings->name##_id = (struct nn_object){++s->last_id, s}; \
    bindings->name = (type)&bindings->name##_id
    RESERVE(VkDescriptorSetLayout, set_layout);
    VkDescriptorSetLayoutCreateInfo set_layout_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_CREATE_INFO, .bindingCount = 1,
        .pBindings = &(VkDescriptorSetLayoutBinding){
            .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, .descriptorCount = 1,
            .stageFlags = VK_SHADER_STAGE_COMPUTE_BIT,
        },
    };
    CHECK(37, vkCreateDescriptorSetLayout, device, &set_layout_info, NULL, &bindings->set_layout);
    if (!bindings->set_layout) return 37;
    RESERVE(VkDescriptorPool, pool);
    VkDescriptorPoolCreateInfo pool_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_POOL_CREATE_INFO, .maxSets = 1, .poolSizeCount = 1,
        .pPoolSizes = &(VkDescriptorPoolSize){ VK_DESCRIPTOR_TYPE_STORAGE_BUFFER, 1 },
    };
    CHECK(38, vkCreateDescriptorPool, device, &pool_info, NULL, &bindings->pool);
    if (!bindings->pool) return 38;
    RESERVE(VkDescriptorSet, set);
    VkDescriptorSetAllocateInfo set_info = {
        .sType = VK_STRUCTURE_TYPE_DESCRIPTOR_SET_ALLOCATE_INFO, .descriptorPool = bindings->pool,
        .descriptorSetCount = 1, .pSetLayouts = &bindings->set_layout,
    };
    CHECK(39, vkAllocateDescriptorSets, device, &set_info, &bindings->set);
    if (!bindings->set) return 39;
    vn_encode_vkUpdateDescriptorSets(begin(s,false), 0, device, 1, &(VkWriteDescriptorSet){
        .sType = VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET, .dstSet = bindings->set, .descriptorCount = 1,
        .descriptorType = VK_DESCRIPTOR_TYPE_STORAGE_BUFFER,
        .pBufferInfo = &(VkDescriptorBufferInfo){out, 0, bytes},
    }, 0, NULL);
    if (!execute(s, VK_COMMAND_TYPE_vkUpdateDescriptorSets_EXT, 0)) return 40;
    RESERVE(VkPipelineLayout, layout);
    VkPipelineLayoutCreateInfo layout_info = {
        .sType = VK_STRUCTURE_TYPE_PIPELINE_LAYOUT_CREATE_INFO,
        .setLayoutCount = 1, .pSetLayouts = &bindings->set_layout,
    };
    CHECK(41, vkCreatePipelineLayout, device, &layout_info, NULL, &bindings->layout);
    if (!bindings->layout) return 41;

#undef RESERVE
    return 0;
}

static void release_storage(struct vn_cs_encoder *enc, VkDevice device,
                            struct storage_bindings *bindings) {
    vn_encode_vkDestroyPipelineLayout(enc, 0, device, bindings->layout, NULL);
    vn_encode_vkDestroyDescriptorPool(enc, 0, device, bindings->pool, NULL);
    vn_encode_vkDestroyDescriptorSetLayout(enc, 0, device, bindings->set_layout, NULL);
}
