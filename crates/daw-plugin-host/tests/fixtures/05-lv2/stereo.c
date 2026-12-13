// SPDX-License-Identifier: GPL-3.0-or-later
// Stereo gain test plug-in for the LV2 host (launch 290).
#include <lv2/core/lv2.h>
#include <stdint.h>
#include <stdlib.h>

#define STEREO_URI "urn:rusty:test:lv2:stereo-gain"

enum { IN_L, IN_R, OUT_L, OUT_R, GAIN };

typedef struct {
    const float* in_l;
    const float* in_r;
    const float* gain;
    float* out_l;
    float* out_r;
} Stereo;

static LV2_Handle instantiate(const LV2_Descriptor* descriptor,
                              double rate,
                              const char* bundle,
                              const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)rate;
    (void)bundle;
    (void)features;
    return calloc(1, sizeof(Stereo));
}

static void connect_port(LV2_Handle handle, uint32_t port, void* data)
{
    Stereo* stereo = handle;
    switch (port) {
    case IN_L: stereo->in_l = data; break;
    case IN_R: stereo->in_r = data; break;
    case OUT_L: stereo->out_l = data; break;
    case OUT_R: stereo->out_r = data; break;
    case GAIN: stereo->gain = data; break;
    }
}

static void run(LV2_Handle handle, uint32_t frames)
{
    const Stereo* stereo = handle;
    const float gain = *stereo->gain;
    for (uint32_t frame = 0; frame < frames; ++frame) {
        stereo->out_l[frame] = stereo->in_l[frame] * gain;
        stereo->out_r[frame] = stereo->in_r[frame] * gain;
    }
}

static const LV2_Descriptor descriptor = {
    .URI = STEREO_URI,
    .instantiate = instantiate,
    .connect_port = connect_port,
    .run = run,
    .cleanup = free,
};

LV2_SYMBOL_EXPORT const LV2_Descriptor* lv2_descriptor(uint32_t index)
{
    return index == 0 ? &descriptor : NULL;
}
