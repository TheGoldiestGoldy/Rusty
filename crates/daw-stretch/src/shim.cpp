// SPDX-License-Identifier: GPL-3.0-or-later
// Thin owning C ABI over the vendored Signalsmith Stretch (MIT, see vendor/).
// Planar `float**` buffers (no interleave copies), constructor-supplied seed,
// no exceptions across the boundary. All allocation happens in ss_create.
#include <atomic>
#include <cstddef>
#include <cstdlib>
#include <new>
#include "signalsmith-stretch.h"

using Stretch = signalsmith::stretch::SignalsmithStretch<float>;

struct ss_handle {
    Stretch stretch;
    int channels;
    explicit ss_handle(long seed) : stretch(seed), channels(0) {}
};

extern "C" {

// preset: 0 = default, split computation (the only preset engine_rev 1 uses),
//         1 = cheaper (split computation). Returns null on bad arguments or OOM.
ss_handle *ss_create(int channels, int sample_rate, int preset, unsigned int seed) {
    if (channels < 1 || channels > 2 || sample_rate < 8000 || sample_rate > 384000) return nullptr;
    ss_handle *h = nullptr;
    try {
        h = new ss_handle((long)seed);
        h->channels = channels;
        if (preset == 0) h->stretch.presetDefault(channels, (float)sample_rate, true);
        else if (preset == 1) h->stretch.presetCheaper(channels, (float)sample_rate, true);
        else { delete h; return nullptr; }
        return h;
    } catch (...) {
        // An allocation failure after the handle exists must not leak it.
        delete h;
        return nullptr;
    }
}

void ss_destroy(ss_handle *h) { delete h; }
void ss_reset(ss_handle *h) noexcept { h->stretch.reset(); }
int ss_input_latency(const ss_handle *h) { return h->stretch.inputLatency(); }
int ss_output_latency(const ss_handle *h) { return h->stretch.outputLatency(); }
int ss_block_samples(const ss_handle *h) { return h->stretch.blockSamples(); }
int ss_interval_samples(const ss_handle *h) { return h->stretch.intervalSamples(); }
void ss_set_transpose_semitones(ss_handle *h, float semitones) { h->stretch.setTransposeSemitones(semitones); }

// `preroll` is `channels` pointers to `frames` samples each.
void ss_seek(ss_handle *h, const float *const *preroll, int frames, double playback_rate) noexcept {
    h->stretch.seek(preroll, frames, playback_rate);
}

// `input` is `channels` pointers to `in_frames` samples, `output` `channels`
// pointers to `out_frames` samples; the length ratio is the stretch.
void ss_process(ss_handle *h, const float *const *input, int in_frames, float *const *output, int out_frames) noexcept {
    h->stretch.process(input, in_frames, output, out_frames);
}

}  // extern "C"

#ifdef SS_ALLOC_PROBE
// Test-only counting replacement of the global allocation functions. Counters
// are per thread so parallel test threads cannot pollute each other.
static thread_local bool g_probe_on = false;
static thread_local unsigned long g_probe_calls = 0;
static void *counted_alloc(std::size_t n) {
    if (g_probe_on) ++g_probe_calls;
    void *p = std::malloc(n ? n : 1);
    if (!p) throw std::bad_alloc();
    return p;
}
static void counted_free(void *p) {
    if (p && g_probe_on) ++g_probe_calls;
    std::free(p);
}
void *operator new(std::size_t n) { return counted_alloc(n); }
void *operator new[](std::size_t n) { return counted_alloc(n); }
void operator delete(void *p) noexcept { counted_free(p); }
void operator delete[](void *p) noexcept { counted_free(p); }
void operator delete(void *p, std::size_t) noexcept { counted_free(p); }
void operator delete[](void *p, std::size_t) noexcept { counted_free(p); }
extern "C" {
void ss_probe_begin(void) { g_probe_calls = 0; g_probe_on = true; }
unsigned long ss_probe_end(void) { g_probe_on = false; return g_probe_calls; }
// Positive control: one deliberate allocation inside a probe window.
static char *volatile g_sink;
void ss_probe_allocate_once(void) {
    g_sink = new char[16];  // volatile store: the compiler may not elide the pair
    delete[] g_sink;
}
}
#endif
