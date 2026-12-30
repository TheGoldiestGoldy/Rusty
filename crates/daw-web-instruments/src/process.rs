// SPDX-License-Identifier: GPL-3.0-or-later
//! The part of `daw_engine::process` that the native instruments use. The
//! browser plays them where it builds them.

pub fn shared<T>(build: impl FnOnce() -> T) -> T {
    build()
}
