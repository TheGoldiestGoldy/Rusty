// SPDX-License-Identifier: GPL-3.0-or-later
// Plug-in that exercises the LV2 log feature during instantiation.
#include <lv2/core/lv2.h>
#include <lv2/log/log.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define LOG_URI "urn:rusty:test:lv2:log"

static LV2_Handle instantiate(const LV2_Descriptor* descriptor,
                              double rate,
                              const char* bundle,
                              const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)rate;
    (void)bundle;
    for (const LV2_Feature* const* feature = features; feature && *feature; ++feature) {
        if (strcmp((*feature)->URI, LV2_LOG__log) == 0) {
            LV2_Log_Log* log = (*feature)->data;
            log->printf(log->handle, 0, "log printf %d %s\n", 42, "ok"); // DevSkim: ignore DS154189 - constant format, test fixture
            log->printf(log->handle, 0, "log printf plain\n"); // DevSkim: ignore DS154189 - constant format, test fixture
        }
    }
    return calloc(1, 8);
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
    .URI = LOG_URI,
    .instantiate = instantiate,
    .connect_port = connect_port,
    .run = run,
    .cleanup = free,
};

LV2_SYMBOL_EXPORT const LV2_Descriptor* lv2_descriptor(uint32_t index)
{
    return index == 0 ? &descriptor : NULL;
}
