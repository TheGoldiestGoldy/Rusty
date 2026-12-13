// SPDX-License-Identifier: GPL-3.0-or-later
// Deliberately crashes during instantiation to prove that a third-party
// bundle can only kill its supervised worker (launch 290).
#include <lv2/core/lv2.h>
#include <stdint.h>
#include <stdlib.h>

#define CRASH_URI "urn:rusty:test:lv2:crash"

static LV2_Handle instantiate(const LV2_Descriptor* descriptor,
                              double rate,
                              const char* bundle,
                              const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)rate;
    (void)bundle;
    (void)features;
    abort();
}

static void connect_port(LV2_Handle handle, uint32_t port, void* data)
{
    (void)handle;
    (void)port;
    (void)data;
}

static void run(LV2_Handle handle, uint32_t frames)
{
    (void)handle;
    (void)frames;
}

static const LV2_Descriptor descriptor = {
    .URI = CRASH_URI,
    .instantiate = instantiate,
    .connect_port = connect_port,
    .run = run,
    .cleanup = NULL,
};

LV2_SYMBOL_EXPORT const LV2_Descriptor* lv2_descriptor(uint32_t index)
{
    return index == 0 ? &descriptor : NULL;
}
