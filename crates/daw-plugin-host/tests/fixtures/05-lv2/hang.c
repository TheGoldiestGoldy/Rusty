// SPDX-License-Identifier: GPL-3.0-or-later
// Audio effect that blocks inside run(), used to prove that the parent
// bridge's deadline falls back to aligned dry audio instead of hanging the
// application (launch 290).
#include <lv2/core/lv2.h>
#include <stdint.h>
#include <stdlib.h>
#include <unistd.h>

#define HANG_URI "urn:rusty:test:lv2:hang"

enum { IN, OUT };

typedef struct {
    const float* input;
    float* output;
} Hang;

static LV2_Handle instantiate(const LV2_Descriptor* descriptor,
                              double rate,
                              const char* bundle,
                              const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)rate;
    (void)bundle;
    (void)features;
    return calloc(1, sizeof(Hang));
}

static void connect_port(LV2_Handle handle, uint32_t port, void* data)
{
    Hang* hang = handle;
    switch (port) {
    case IN: hang->input = data; break;
    case OUT: hang->output = data; break;
    }
}

static void run(LV2_Handle handle, uint32_t frames)
{
    Hang* hang = handle;
    sleep(30);
    for (uint32_t frame = 0; frame < frames; ++frame) {
        hang->output[frame] = hang->input[frame];
    }
}

static const LV2_Descriptor descriptor = {
    .URI = HANG_URI,
    .instantiate = instantiate,
    .connect_port = connect_port,
    .run = run,
    .cleanup = free,
};

LV2_SYMBOL_EXPORT const LV2_Descriptor* lv2_descriptor(uint32_t index)
{
    return index == 0 ? &descriptor : NULL;
}
