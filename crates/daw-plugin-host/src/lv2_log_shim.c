// SPDX-License-Identifier: GPL-3.0-or-later
// C shim for LV2 host logging (launch 290).
//
// LV2_Log_Log carries C-variadic function pointers. Rust cannot define a
// variadic function on stable, so these tiny wrappers format the message and
// write it to stderr. The Rust host only stores their addresses in the
// feature struct; it never calls through them.
#include <stdarg.h>
#include <stdint.h>
#include <stdio.h>

static unsigned long rusty_lv2_log_budget = 512;

static void rusty_lv2_log_emit(const char* message)
{
    if (rusty_lv2_log_budget == 0) {
        return;
    }
    if (--rusty_lv2_log_budget == 0) {
        fputs("LV2 log: further messages are suppressed\n", stderr);
    }
    fputs("LV2 log: ", stderr);
    fputs(message, stderr);
    if (message[0] != '\0') {
        const char* end = message;
        while (*end) {
            ++end;
        }
        if (end[-1] != '\n') {
            fputc('\n', stderr);
        }
    }
}

int rusty_lv2_log_printf(void* handle, uint32_t type, const char* fmt, ...)
{
    (void)handle;
    (void)type;
    if (!fmt) {
        return 0;
    }
    char buffer[1024];
    va_list ap;
    va_start(ap, fmt);
    int written = vsnprintf(buffer, sizeof(buffer), fmt, ap); // DevSkim: ignore DS154189 - bounded by sizeof(buffer)
    va_end(ap);
    rusty_lv2_log_emit(buffer);
    return written;
}

int rusty_lv2_log_vprintf(void* handle, uint32_t type, const char* fmt, va_list ap)
{
    (void)handle;
    (void)type;
    if (!fmt) {
        return 0;
    }
    char buffer[1024];
    int written = vsnprintf(buffer, sizeof(buffer), fmt, ap); // DevSkim: ignore DS154189 - bounded by sizeof(buffer)
    rusty_lv2_log_emit(buffer);
    return written;
}
