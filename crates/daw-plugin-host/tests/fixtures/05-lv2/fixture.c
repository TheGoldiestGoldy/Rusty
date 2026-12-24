// SPDX-License-Identifier: GPL-3.0-or-later
#include "fixture.h"

#include <lv2/atom/atom.h>
#include <lv2/atom/util.h>
#include <lv2/core/lv2.h>
#include <lv2/core/lv2_util.h>
#include <lv2/midi/midi.h>
#include <lv2/state/state.h>
#include <lv2/time/time.h>
#include <lv2/urid/urid.h>

#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

_Static_assert(ATOMIC_INT_LOCK_FREE == 2, "Fixture requires lock-free note state");

typedef struct {
    const float* input;
    float* output;
    const float* gain;
} Gain;

typedef struct {
    const LV2_Atom_Sequence* events;
    float* output;
    float* bpm;
    float* bar;
    float* beat;
    float* speed;
    atomic_int held_note;
    struct {
        LV2_URID sequence;
        LV2_URID object;
        LV2_URID floating;
        LV2_URID integer;
        LV2_URID long_integer;
        LV2_URID midi;
        LV2_URID position;
        LV2_URID bpm;
        LV2_URID bar;
        LV2_URID beat;
        LV2_URID speed;
        LV2_URID held_note;
    } uris;
} Instrument;

static LV2_Handle instantiate_gain(const LV2_Descriptor* descriptor,
                                   double sample_rate,
                                   const char* bundle_path,
                                   const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)sample_rate;
    (void)bundle_path;
    (void)features;
    return calloc(1, sizeof(Gain));
}

static void connect_gain(LV2_Handle handle, uint32_t port, void* data)
{
    Gain* gain = handle;
    switch (port) {
    case GAIN_INPUT: gain->input = data; break;
    case GAIN_OUTPUT: gain->output = data; break;
    case GAIN_CONTROL: gain->gain = data; break;
    }
}

static void run_gain(LV2_Handle handle, uint32_t frames)
{
    const Gain* gain = handle;
    const float multiplier = *gain->gain;
    for (uint32_t frame = 0; frame < frames; ++frame) {
        gain->output[frame] = gain->input[frame] * multiplier;
    }
}

static LV2_Handle instantiate_instrument(const LV2_Descriptor* descriptor,
                                         double sample_rate,
                                         const char* bundle_path,
                                         const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)sample_rate;
    (void)bundle_path;
    const LV2_URID_Map* map = lv2_features_data(features, LV2_URID__map);
    if (!map) {
        return NULL;
    }
    Instrument* instrument = calloc(1, sizeof(Instrument));
    if (!instrument) {
        return NULL;
    }
    instrument->uris.sequence = map->map(map->handle, LV2_ATOM__Sequence);
    instrument->uris.object = map->map(map->handle, LV2_ATOM__Object);
    instrument->uris.floating = map->map(map->handle, LV2_ATOM__Float);
    instrument->uris.integer = map->map(map->handle, LV2_ATOM__Int);
    instrument->uris.long_integer = map->map(map->handle, LV2_ATOM__Long);
    instrument->uris.midi = map->map(map->handle, LV2_MIDI__MidiEvent);
    instrument->uris.position = map->map(map->handle, LV2_TIME__Position);
    instrument->uris.bpm = map->map(map->handle, LV2_TIME__beatsPerMinute);
    instrument->uris.bar = map->map(map->handle, LV2_TIME__bar);
    instrument->uris.beat = map->map(map->handle, LV2_TIME__barBeat);
    instrument->uris.speed = map->map(map->handle, LV2_TIME__speed);
    instrument->uris.held_note = map->map(map->handle, HELD_NOTE_URI);
    atomic_init(&instrument->held_note, 0);
    return instrument;
}

static void connect_instrument(LV2_Handle handle, uint32_t port, void* data)
{
    Instrument* instrument = handle;
    switch (port) {
    case INSTRUMENT_EVENTS: instrument->events = data; break;
    case INSTRUMENT_OUTPUT: instrument->output = data; break;
    case INSTRUMENT_BPM: instrument->bpm = data; break;
    case INSTRUMENT_BAR: instrument->bar = data; break;
    case INSTRUMENT_BEAT: instrument->beat = data; break;
    case INSTRUMENT_SPEED: instrument->speed = data; break;
    }
}

static void read_position(const Instrument* instrument, const LV2_Atom_Object* position)
{
    if (position->body.otype != instrument->uris.position) {
        return;
    }
    const LV2_Atom* bpm = NULL;
    const LV2_Atom* bar = NULL;
    const LV2_Atom* beat = NULL;
    const LV2_Atom* speed = NULL;
    lv2_atom_object_get_typed(position,
                              instrument->uris.bpm, &bpm, instrument->uris.floating,
                              instrument->uris.bar, &bar, instrument->uris.long_integer,
                              instrument->uris.beat, &beat, instrument->uris.floating,
                              instrument->uris.speed, &speed, instrument->uris.floating,
                              (uint32_t)0);
    if (instrument->bpm && bpm && bpm->size == sizeof(float)) {
        *instrument->bpm = ((const LV2_Atom_Float*)bpm)->body;
    }
    if (instrument->bar && bar && bar->size == sizeof(int64_t)) {
        *instrument->bar = (float)((const LV2_Atom_Long*)bar)->body;
    }
    if (instrument->beat && beat && beat->size == sizeof(float)) {
        *instrument->beat = ((const LV2_Atom_Float*)beat)->body;
    }
    if (instrument->speed && speed && speed->size == sizeof(float)) {
        *instrument->speed = ((const LV2_Atom_Float*)speed)->body;
    }
}

static int read_note(const uint8_t* message, int held_note)
{
    const uint8_t status = message[0] & 0xF0;
    if (message[1] > 127) {
        return held_note;
    }
    const int note = message[1] + 1;
    if (status == LV2_MIDI_MSG_NOTE_ON && message[2] != 0) {
        return note;
    }
    if ((status == LV2_MIDI_MSG_NOTE_OFF || status == LV2_MIDI_MSG_NOTE_ON) &&
        note == held_note) {
        return 0;
    }
    return held_note;
}

static void render_note(float* output, uint32_t begin, uint32_t end, int held_note)
{
    const float amplitude = (float)held_note / 128.0f;
    for (uint32_t frame = begin; frame < end; ++frame) {
        output[frame] = amplitude;
    }
}

static void run_instrument(LV2_Handle handle, uint32_t frames)
{
    Instrument* instrument = handle;
    int held_note = atomic_load_explicit(&instrument->held_note, memory_order_relaxed);
    uint32_t cursor = 0;
    if (instrument->events->atom.type == instrument->uris.sequence) {
        LV2_ATOM_SEQUENCE_FOREACH(instrument->events, event) {
            if (event->time.frames < cursor || event->time.frames >= frames) {
                continue;
            }
            const uint32_t frame = (uint32_t)event->time.frames;
            render_note(instrument->output, cursor, frame, held_note);
            cursor = frame;
            if (event->body.type == instrument->uris.midi && event->body.size == 3) {
                held_note = read_note(LV2_ATOM_BODY_CONST(&event->body), held_note);
            } else if (event->body.type == instrument->uris.object &&
                       event->body.size >= sizeof(LV2_Atom_Object_Body)) {
                read_position(instrument, (const LV2_Atom_Object*)&event->body);
            }
        }
    }
    render_note(instrument->output, cursor, frames, held_note);
    atomic_store_explicit(&instrument->held_note, held_note, memory_order_relaxed);
}

static LV2_State_Status save_state(LV2_Handle handle,
                                   LV2_State_Store_Function store,
                                   LV2_State_Handle state,
                                   uint32_t flags,
                                   const LV2_Feature* const* features)
{
    (void)flags;
    (void)features;
    const Instrument* instrument = handle;
    const int32_t note = atomic_load_explicit(&instrument->held_note, memory_order_relaxed);
    return store(state, instrument->uris.held_note, &note, sizeof(note),
                 instrument->uris.integer, LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE);
}

static LV2_State_Status restore_state(LV2_Handle handle,
                                      LV2_State_Retrieve_Function retrieve,
                                      LV2_State_Handle state,
                                      uint32_t flags,
                                      const LV2_Feature* const* features)
{
    (void)flags;
    (void)features;
    Instrument* instrument = handle;
    size_t size = 0;
    uint32_t type = 0;
    const void* value = retrieve(state, instrument->uris.held_note, &size, &type, NULL);
    int32_t note = 0;
    if (value) {
        if (type != instrument->uris.integer || size != sizeof(note)) {
            return LV2_STATE_ERR_BAD_TYPE;
        }
        memcpy(&note, value, sizeof(note)); // DevSkim: ignore DS121708 - size checked above
        if (note < 0 || note > 128) {
            return LV2_STATE_ERR_UNKNOWN;
        }
    }
    atomic_store_explicit(&instrument->held_note, note, memory_order_relaxed);
    return LV2_STATE_SUCCESS;
}

static const void* instrument_extension(const char* uri)
{
    static const LV2_State_Interface state = {save_state, restore_state};
    return strcmp(uri, LV2_STATE__interface) == 0 ? &state : NULL;
}

LV2_SYMBOL_EXPORT const LV2_Descriptor* lv2_descriptor(uint32_t index)
{
    static const LV2_Descriptor descriptors[] = {
        {
            .URI = GAIN_URI,
            .instantiate = instantiate_gain,
            .connect_port = connect_gain,
            .run = run_gain,
            .cleanup = free,
        },
        {
            .URI = INSTRUMENT_URI,
            .instantiate = instantiate_instrument,
            .connect_port = connect_instrument,
            .run = run_instrument,
            .cleanup = free,
            .extension_data = instrument_extension,
        },
    };
    return index < sizeof(descriptors) / sizeof(*descriptors) ? &descriptors[index] : NULL;
}
