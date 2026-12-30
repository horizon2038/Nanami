#pragma once
#include <stdint.h>

struct dri3_target;
struct dri3_target *open_dri3(uint32_t side);
int dri3_fd(const struct dri3_target *target);
uint32_t dri3_stride(const struct dri3_target *target);
uint32_t dri3_size(const struct dri3_target *target);
void copy_dri3(struct dri3_target *target, const uint32_t *pixels);
const uint32_t *read_dri3(struct dri3_target *target);
void end_read_dri3(struct dri3_target *target);
void show_dri3(struct dri3_target *target);
void close_dri3(struct dri3_target *target);
void present_dri3(const uint32_t *pixels, uint32_t side);
void present_dri3_flips(void);
