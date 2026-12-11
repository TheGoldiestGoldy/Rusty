// SPDX-License-Identifier: GPL-3.0-or-later
// C bridge for the LV2 worker interface (launch 290).
//
// The plug-in hands the host a pointer to its LV2_Worker_Interface. Calling
// through a Rust raw pointer makes static analysis (reasonably) treat the
// pointer as potentially invalid. These tiny wrappers perform the same calls
// in C, where the pointer's provenance is the plug-in's own extension_data.
#include <lv2/worker/worker.h>
#include <stdint.h>

int rusty_lv2_worker_work(const void* interface,
                          void* handle,
                          LV2_Worker_Respond_Function respond,
                          void* respond_handle,
                          uint32_t size,
                          const void* data)
{
    const LV2_Worker_Interface* worker = interface;
    if (!worker || !worker->work) {
        return 1;
    }
    return worker->work(handle, respond, respond_handle, size, data);
}

int rusty_lv2_worker_response(const void* interface,
                              void* handle,
                              uint32_t size,
                              const void* data)
{
    const LV2_Worker_Interface* worker = interface;
    if (!worker || !worker->work_response) {
        return 0;
    }
    return worker->work_response(handle, size, data);
}

int rusty_lv2_worker_end_run(const void* interface, void* handle)
{
    const LV2_Worker_Interface* worker = interface;
    if (!worker || !worker->end_run) {
        return 0;
    }
    return worker->end_run(handle);
}
