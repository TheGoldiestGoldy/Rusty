// SPDX-License-Identifier: GPL-3.0-or-later
#ifndef RUSTY_LV2_FIXTURE_H
#define RUSTY_LV2_FIXTURE_H

#define GAIN_URI "urn:rusty:test:lv2:gain"
#define INSTRUMENT_URI "urn:rusty:test:lv2:instrument"
#define HELD_NOTE_URI "urn:rusty:test:lv2:held-note"

enum GainPort {
    GAIN_INPUT,
    GAIN_OUTPUT,
    GAIN_CONTROL,
};

enum InstrumentPort {
    INSTRUMENT_EVENTS,
    INSTRUMENT_OUTPUT,
    INSTRUMENT_BPM,
    INSTRUMENT_BAR,
    INSTRUMENT_BEAT,
    INSTRUMENT_SPEED,
};

#endif
