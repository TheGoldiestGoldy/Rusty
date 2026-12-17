// SPDX-License-Identifier: GPL-3.0-or-later
// Plug-in that asks the host worker thread for a response in run().
#include <lv2/atom/atom.h>
#include <lv2/core/lv2.h>
#include <lv2/worker/worker.h>
#include <stdatomic.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define WORKER_URI "urn:rusty:test:lv2:worker"

enum { IN, OUT, NOTIFY };

typedef struct {
    const float* input;
    float* output;
    LV2_Atom_Sequence* notify;
    const LV2_Worker_Schedule* schedule;
    atomic_int state;
} WorkerTest;

static LV2_Worker_Status work(LV2_Handle handle,
                              LV2_Worker_Respond_Function respond,
                              LV2_Worker_Respond_Handle respond_handle,
                              uint32_t size,
                              const void* data)
{
    (void)handle;
    (void)size;
    (void)data;
    static const char pong[] = "pong";
    return respond(respond_handle, 4, pong);
}

static LV2_Worker_Status work_response(LV2_Handle handle, uint32_t size, const void* data)
{
    WorkerTest* worker = handle;
    if (size == 4 && data && memcmp(data, "pong", 4) == 0) {
        atomic_store_explicit(&worker->state, 2, memory_order_release);
    }
    return LV2_WORKER_SUCCESS;
}

static LV2_Worker_Status end_run(LV2_Handle handle)
{
    (void)handle;
    return LV2_WORKER_SUCCESS;
}

static const LV2_Worker_Interface worker_interface = {
    .work = work,
    .work_response = work_response,
    .end_run = end_run,
};

static const void* extension_data(const char* uri)
{
    return strcmp(uri, LV2_WORKER__interface) == 0 ? &worker_interface : NULL;
}

static LV2_Handle instantiate(const LV2_Descriptor* descriptor,
                              double rate,
                              const char* bundle,
                              const LV2_Feature* const* features)
{
    (void)descriptor;
    (void)rate;
    (void)bundle;
    WorkerTest* worker = calloc(1, sizeof(WorkerTest));
    if (!worker) {
        return NULL;
    }
    atomic_init(&worker->state, 0);
    for (const LV2_Feature* const* feature = features; feature && *feature; ++feature) {
        if (strcmp((*feature)->URI, LV2_WORKER__schedule) == 0) {
            worker->schedule = (*feature)->data;
        }
    }
    return worker;
}

static void connect_port(LV2_Handle handle, uint32_t port, void* data)
{
    WorkerTest* worker = handle;
    switch (port) {
    case IN: worker->input = data; break;
    case OUT: worker->output = data; break;
    case NOTIFY: worker->notify = data; break;
    }
}

static void run(LV2_Handle handle, uint32_t frames)
{
    WorkerTest* worker = handle;
    int state = atomic_load_explicit(&worker->state, memory_order_acquire);
    if (state == 0 && worker->schedule) {
        static const char ping[] = "ping";
        atomic_store_explicit(&worker->state, 1, memory_order_release);
        worker->schedule->schedule_work(worker->schedule->handle, 4, ping);
        state = 1;
    }
    float value = state == 2 ? 0.5f : 0.0f;
    // The host states the free space of an output atom port in atom.size
    // before every run(). Report a host that does not as -1.
    if (worker->notify->atom.size < 1024) {
        value = -1.0f;
    }
    worker->notify->atom.size = sizeof(LV2_Atom_Sequence_Body);
    for (uint32_t frame = 0; frame < frames; ++frame) {
        worker->output[frame] = value;
    }
}

static const LV2_Descriptor descriptor = {
    .URI = WORKER_URI,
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
