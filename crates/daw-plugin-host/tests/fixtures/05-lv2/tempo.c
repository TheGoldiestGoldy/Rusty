// SPDX-License-Identifier: GPL-3.0-or-later
// Tempo-synced test effect (launch 300): output = input * (bpm / 100), with
// bpm taken from the host's time:Position atom. Without a position it is 1.0.
#include <lv2/atom/atom.h>
#include <lv2/atom/util.h>
#include <lv2/core/lv2.h>
#include <lv2/time/time.h>
#include <lv2/urid/urid.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define TEMPO_URI "urn:rusty:test:lv2:tempo"

enum { EVENTS, IN, OUT };

typedef struct {
    const LV2_Atom_Sequence* events;
    const float* in;
    float* out;
    LV2_URID position;
    LV2_URID bpm;
    LV2_URID floating;
    LV2_URID object;
    float factor;
} Tempo;

static LV2_Handle instantiate(const LV2_Descriptor* descriptor,
                              double rate,
                              const char* bundle,
                              const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)rate;
    (void)bundle;
    Tempo* self = calloc(1, sizeof(Tempo));
    LV2_URID_Map* map = NULL;
    for (const LV2_Feature* const* f = features; f && *f; ++f) {
        if (strcmp((*f)->URI, LV2_URID__map) == 0) map = (*f)->data;
    }
    if (!self || !map) {
        free(self);
        return NULL;
    }
    self->position = map->map(map->handle, LV2_TIME__Position);
    self->bpm = map->map(map->handle, LV2_TIME__beatsPerMinute);
    self->floating = map->map(map->handle, LV2_ATOM__Float);
    self->object = map->map(map->handle, LV2_ATOM__Object);
    self->factor = 1.0f;
    return self;
}

static void connect_port(LV2_Handle handle, uint32_t port, void* data)
{
    Tempo* self = handle;
    switch (port) {
    case EVENTS: self->events = data; break;
    case IN: self->in = data; break;
    case OUT: self->out = data; break;
    }
}

static void run(LV2_Handle handle, uint32_t frames)
{
    Tempo* self = handle;
    LV2_ATOM_SEQUENCE_FOREACH(self->events, event)
    {
        if (event->body.type != self->object ||
            event->body.size < sizeof(LV2_Atom_Object_Body)) {
            continue;
        }
        const LV2_Atom_Object* object = (const LV2_Atom_Object*)&event->body;
        if (object->body.otype != self->position) {
            continue;
        }
        const LV2_Atom* bpm = NULL;
        lv2_atom_object_get_typed(object, self->bpm, &bpm, self->floating, (uint32_t)0);
        if (bpm && bpm->size == sizeof(float)) {
            self->factor = ((const LV2_Atom_Float*)bpm)->body / 100.0f;
        }
    }
    for (uint32_t i = 0; i < frames; ++i) {
        self->out[i] = self->in[i] * self->factor;
    }
}

static const LV2_Descriptor descriptor = {
    .URI = TEMPO_URI,
    .instantiate = instantiate,
    .connect_port = connect_port,
    .run = run,
    .cleanup = free,
};

LV2_SYMBOL_EXPORT const LV2_Descriptor* lv2_descriptor(uint32_t index)
{
    return index == 0 ? &descriptor : NULL;
}
