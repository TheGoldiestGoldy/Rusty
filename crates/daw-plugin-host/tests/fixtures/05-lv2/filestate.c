// SPDX-License-Identifier: GPL-3.0-or-later
// Mono gain plug-in whose saved state lives in a host-provided project-local
// file (launch 300). It writes its gain with state:makePath, stores the
// abstract path with state:mapPath, and reads it back through absolute_path.
#include <lv2/atom/atom.h>
#include <lv2/core/lv2.h>
#include <lv2/state/state.h>
#include <lv2/urid/urid.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define FILESTATE_URI "urn:rusty:test:lv2:filestate"
#define FILE_KEY "urn:rusty:test:lv2:filestate#gain-file"

enum { IN, OUT, GAIN };

typedef struct {
    const float* in;
    float* out;
    const float* gain;
    LV2_URID_Map* map;
    LV2_URID file_key;
    LV2_URID atom_path;
    float restored;
    int has_restored;
    uint32_t inverted;
} FileState;

static LV2_Handle instantiate(const LV2_Descriptor* descriptor,
                              double rate,
                              const char* bundle,
                              const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)rate;
    (void)bundle;
    FileState* self = calloc(1, sizeof(FileState));
    if (!self) {
        return NULL;
    }
    for (const LV2_Feature* const* f = features; f && *f; ++f) {
        if (strcmp((*f)->URI, LV2_URID__map) == 0) {
            self->map = (*f)->data;
        }
    }
    if (!self->map) {
        free(self);
        return NULL;
    }
    self->file_key = self->map->map(self->map->handle, FILE_KEY);
    self->atom_path = self->map->map(self->map->handle, LV2_ATOM__Path);
    return self;
}

static void connect_port(LV2_Handle handle, uint32_t port, void* data)
{
    FileState* self = handle;
    switch (port) {
    case IN: self->in = data; break;
    case OUT: self->out = data; break;
    case GAIN: self->gain = data; break;
    }
}

static void run(LV2_Handle handle, uint32_t frames)
{
    FileState* self = handle;
    if (self->has_restored && *self->gain != self->restored) {
        self->has_restored = 0;
    }
    const float gain = self->has_restored ? self->restored : *self->gain;
    for (uint32_t i = 0; i < frames; ++i) {
        if (self->in[i] > 0.9f) self->inverted = 1;
        self->out[i] = self->in[i] * (self->inverted ? -gain : gain);
    }
}

static LV2_State_Status save(LV2_Handle handle,
                             LV2_State_Store_Function store,
                             LV2_State_Handle state,
                             uint32_t flags,
                             const LV2_Feature* const* features)
{
    (void)flags;
    FileState* self = handle;
    LV2_State_Make_Path* make = NULL;
    LV2_State_Map_Path* map = NULL;
    for (const LV2_Feature* const* f = features; f && *f; ++f) {
        if (strcmp((*f)->URI, LV2_STATE__makePath) == 0) make = (*f)->data;
        if (strcmp((*f)->URI, LV2_STATE__mapPath) == 0) map = (*f)->data;
    }
    if (!make || !map) {
        return LV2_STATE_ERR_NO_FEATURE;
    }
    const float gain = self->has_restored ? self->restored : *self->gain;
    char* absolute = make->path(make->handle, "sub/gain.bin");
    if (!absolute) return LV2_STATE_ERR_UNKNOWN;
    FILE* file = fopen(absolute, "wb"); // DevSkim: ignore DS154189 - checked file, test fixture
    if (!file) { free(absolute); return LV2_STATE_ERR_UNKNOWN; }
    const int written = fwrite(&gain, sizeof gain, 1, file) == 1
        && fwrite(&self->inverted, sizeof self->inverted, 1, file) == 1;
    fclose(file);
    if (!written) { free(absolute); return LV2_STATE_ERR_UNKNOWN; }
    char* abstract = map->abstract_path(map->handle, absolute);
    free(absolute);
    if (!abstract) return LV2_STATE_ERR_UNKNOWN;
    const LV2_State_Status status = store(state, self->file_key, abstract,
                                          strlen(abstract) + 1, self->atom_path, // DevSkim: ignore DS140021 - host returns a NUL-terminated path, test fixture
                                          LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE);
    free(abstract);
    return status;
}

static LV2_State_Status restore(LV2_Handle handle,
                                LV2_State_Retrieve_Function retrieve,
                                LV2_State_Handle state,
                                uint32_t flags,
                                const LV2_Feature* const* features)
{
    (void)flags;
    FileState* self = handle;
    LV2_State_Map_Path* map = NULL;
    for (const LV2_Feature* const* f = features; f && *f; ++f) {
        if (strcmp((*f)->URI, LV2_STATE__mapPath) == 0) map = (*f)->data;
    }
    if (!map) return LV2_STATE_ERR_NO_FEATURE;
    size_t size = 0;
    uint32_t type = 0;
    uint32_t vflags = 0;
    const char* abstract = retrieve(state, self->file_key, &size, &type, &vflags);
    if (!abstract || type != self->atom_path) return LV2_STATE_ERR_NO_PROPERTY;
    char* absolute = map->absolute_path(map->handle, abstract);
    if (!absolute) return LV2_STATE_ERR_UNKNOWN;
    FILE* file = fopen(absolute, "rb"); // DevSkim: ignore DS154189 - checked file, test fixture
    free(absolute);
    if (!file) return LV2_STATE_ERR_UNKNOWN;
    float gain = 0.0f;
    const size_t read = fread(&gain, sizeof gain, 1, file);
    uint32_t inverted = 0;
    // Older fixture state stores only the gain.
    if (fread(&inverted, sizeof inverted, 1, file) != 1) inverted = 0;
    const int io_error = ferror(file);
    fclose(file);
    if (read != 1 || io_error) return LV2_STATE_ERR_UNKNOWN;
    self->restored = gain;
    self->has_restored = 1;
    self->inverted = inverted;
    return LV2_STATE_SUCCESS;
}

static const LV2_State_Interface state_interface = { save, restore };

static const void* extension_data(const char* uri)
{
    return strcmp(uri, LV2_STATE__interface) == 0 ? &state_interface : NULL;
}

static const LV2_Descriptor descriptor = {
    .URI = FILESTATE_URI,
    .instantiate = instantiate,
    .connect_port = connect_port,
    .run = run,
    .cleanup = free,
    .extension_data = extension_data,
};

LV2_SYMBOL_EXPORT const LV2_Descriptor* lv2_descriptor(uint32_t index)
{
    return index == 0 ? &descriptor : NULL;
}
