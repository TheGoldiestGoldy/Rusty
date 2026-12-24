// SPDX-License-Identifier: GPL-3.0-or-later
// Thin owning C ABI over the vendored Signalsmith Stretch (MIT, see vendor/).
// Planar `float**` buffers (no interleave copies), constructor-supplied seed,
// no exceptions across the boundary. All allocation happens in ss_create.
#include <atomic>
#include <cstddef>
#include <cstdlib>
#include <memory>
#include <new>
#include <utility>
#include "signalsmith-stretch.h"

using Stretch = signalsmith::stretch::SignalsmithStretch<float>;

struct ss_handle {
    std::unique_ptr<Stretch> stretch;
    int channels;
    int sample_rate;
    int preset;
    unsigned int seed;
    explicit ss_handle(long seed_) : stretch(new Stretch((long)seed_)), channels(0), sample_rate(0), preset(0), seed((unsigned int)seed_) {}
};

static void configure(Stretch &s, int channels, int sample_rate, int preset) {
    if (preset == 0) s.presetDefault(channels, (float)sample_rate, true);
    else if (preset == 1) s.presetCheaper(channels, (float)sample_rate, true);
    else s.configure(channels, sample_rate * 12 / 100, sample_rate / 50, true);
}

extern "C" {

// preset: 0 = default, split computation (the only preset engine_rev 1 uses),
//         1 = cheaper, 2 = 120 ms window / 20 ms interval (both split).
// Returns null on bad arguments or OOM.
ss_handle *ss_create(int channels, int sample_rate, int preset, unsigned int seed) {
    if (channels < 1 || channels > 2 || sample_rate < 8000 || sample_rate > 384000) return nullptr;
    ss_handle *h = nullptr;
    try {
        h = new ss_handle((long)seed);
        h->channels = channels;
        h->sample_rate = sample_rate;
        h->preset = preset;
        if (preset < 0 || preset > 2) { delete h; return nullptr; }
        configure(*h->stretch, channels, sample_rate, preset);
        return h;
    } catch (...) {
        // An allocation failure after the handle exists must not leak it.
        delete h;
        return nullptr;
    }
}

void ss_destroy(ss_handle *h) { delete h; }

// Rebuilds the algorithm exactly as ss_create did, with the original seed, so a
// restart reproduces a fresh instance's bits (reset() alone keeps the random
// number stream position). Allocates: never call from the audio thread.
// Returns 1 on success, 0 if allocation failed (the old state is kept).
int ss_restart(ss_handle *h) {
    try {
        std::unique_ptr<Stretch> fresh(new Stretch((long)h->seed));
        configure(*fresh, h->channels, h->sample_rate, h->preset);
        h->stretch = std::move(fresh);
        return 1;
    } catch (...) {
        return 0;
    }
}
void ss_reset(ss_handle *h) noexcept { h->stretch->reset(); }
int ss_input_latency(const ss_handle *h) { return h->stretch->inputLatency(); }
int ss_output_latency(const ss_handle *h) { return h->stretch->outputLatency(); }
int ss_block_samples(const ss_handle *h) { return h->stretch->blockSamples(); }
int ss_interval_samples(const ss_handle *h) { return h->stretch->intervalSamples(); }
void ss_set_transpose_semitones(ss_handle *h, float semitones) { h->stretch->setTransposeSemitones(semitones); }
// Pitch shift that keeps only the tonal content below `tonality_hz`; the rest
// is left unshifted, which gives the textured sound of Texture clips.
void ss_set_transpose_tonal(ss_handle *h, float semitones, float tonality_hz) {
    // The header takes the limit as a fraction of the sample rate, not in Hz.
    h->stretch->setTransposeSemitones(semitones, tonality_hz / (float)h->sample_rate);
}

// `preroll` is `channels` pointers to `frames` samples each.
void ss_seek(ss_handle *h, const float *const *preroll, int frames, double playback_rate) noexcept {
    h->stretch->seek(preroll, frames, playback_rate);
}

// `input` is `channels` pointers to `in_frames` samples, `output` `channels`
// pointers to `out_frames` samples; the length ratio is the stretch.
void ss_process(ss_handle *h, const float *const *input, int in_frames, float *const *output, int out_frames) noexcept {
    h->stretch->process(input, in_frames, output, out_frames);
}

}  // extern "C"

#ifdef SS_ALLOC_PROBE
// Test-only counting replacement of the global allocation functions. Counters
// are per thread so parallel test threads cannot pollute each other.
static thread_local bool g_probe_on = false;
static thread_local unsigned long g_probe_calls = 0;
static void *counted_alloc(std::size_t n) {
    if (g_probe_on) ++g_probe_calls;
    void *p = std::malloc(n ? n : 1); // DevSkim: ignore DS161085 - null result is checked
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
static thread_local char *volatile g_sink;
void ss_probe_allocate_once(void) {
    g_sink = new char[16];  // volatile store: the compiler may not elide the pair
    delete[] g_sink;
}
}
#endif
