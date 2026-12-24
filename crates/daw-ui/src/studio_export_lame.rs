// SPDX-License-Identifier: GPL-3.0-or-later

use super::*;

use std::ffi::{c_int, c_void};

pub(super) struct LameHandle {
    pub(super) state: std::ptr::NonNull<c_void>,
    pub(super) close: unsafe extern "C" fn(*mut c_void) -> c_int,
}

impl Drop for LameHandle {
    fn drop(&mut self) {
        // SAFETY: this is the matching close function from the live library
        // and this guard owns the state returned by lame_init.
        unsafe { (self.close)(self.state.as_ptr()) };
    }
}

pub(super) fn write_export_mp3(
    output: &Path,
    rate: u32,
    format: ExportFormat,
    bitrate: u16,
    chunks: impl Iterator<Item = Result<Vec<f32>, String>>,
) -> Result<(), String> {
    // SAFETY: load the system LAME ABI. Its handle outlives every symbol
    // and the encoder state below.
    let library = unsafe { libloading::Library::new("libmp3lame.so.0") }
        .map_err(|error| format!("load system libmp3lame.so.0: {error}"))?;
    type State = *mut c_void;
    type Init = unsafe extern "C" fn() -> State;
    type StateFn = unsafe extern "C" fn(State) -> c_int;
    type Set = unsafe extern "C" fn(State, c_int) -> c_int;
    type SetId3 = unsafe extern "C" fn(State, c_int);
    type Encode = unsafe extern "C" fn(State, *const f32, c_int, *mut u8, c_int) -> c_int;
    type Flush = unsafe extern "C" fn(State, *mut u8, c_int) -> c_int;
    type Tag = unsafe extern "C" fn(State, *mut u8, usize) -> usize;
    // SAFETY: the signatures match the libmp3lame public header. The
    // returned state stays open until the guard is dropped.
    let (handle, encode, flush, tag) = unsafe {
        let init = library.get::<Init>(b"lame_init").map_err(export_error)?;
        let close = library
            .get::<StateFn>(b"lame_close")
            .map_err(export_error)?;
        let state = std::ptr::NonNull::new(init()).ok_or("initialize lame encoder")?;
        let handle = LameHandle {
            state,
            close: *close,
        };
        let set = |symbol: &[u8], value| -> Result<(), String> {
            let function = library.get::<Set>(symbol).map_err(export_error)?;
            if function(state.as_ptr(), value) == 0 {
                Ok(())
            } else {
                Err(format!("lame rejected {}", String::from_utf8_lossy(symbol)))
            }
        };
        set(b"lame_set_in_samplerate", rate as c_int)?;
        set(b"lame_set_out_samplerate", rate as c_int)?;
        set(b"lame_set_num_channels", 2)?;
        set(b"lame_set_bWriteVbrTag", 1)?;
        match format {
            ExportFormat::Mp3Cbr => set(b"lame_set_brate", c_int::from(bitrate))?,
            ExportFormat::Mp3V0 => {
                // lame.h vbr_mtrh is the current default VBR encoder.
                set(b"lame_set_VBR", 4)?;
                set(b"lame_set_VBR_q", 0)?;
            }
            _ => return Err("select an mp3 format".into()),
        }
        let no_id3 = library
            .get::<SetId3>(b"lame_set_write_id3tag_automatic")
            .map_err(export_error)?;
        no_id3(state.as_ptr(), 0);
        let init_params = library
            .get::<StateFn>(b"lame_init_params")
            .map_err(export_error)?;
        if init_params(state.as_ptr()) < 0 {
            return Err("set up lame encoder parameters".into());
        }
        let encode = library
            .get::<Encode>(b"lame_encode_buffer_interleaved_ieee_float")
            .map_err(export_error)?;
        let flush = library
            .get::<Flush>(b"lame_encode_flush")
            .map_err(export_error)?;
        let tag = library
            .get::<Tag>(b"lame_get_lametag_frame")
            .map_err(export_error)?;
        (handle, encode, flush, tag)
    };
    let mut writer = ExportWriter::new(fs::File::create(output).map_err(export_error)?);
    let mut mp3 = vec![0_u8; 7200];
    for chunk in chunks {
        let chunk = chunk?;
        let frames = chunk.len() / 2;
        // The public LAME API requires 1.25 bytes per input frame plus 7200.
        mp3.resize(7200 + (5 * frames).div_ceil(4), 0);
        // SAFETY: chunk holds interleaved stereo frames and mp3 supplies the
        // writable byte count passed to the initialized LAME encoder.
        let count = unsafe {
            encode(
                handle.state.as_ptr(),
                chunk.as_ptr(),
                frames as c_int,
                mp3.as_mut_ptr(),
                mp3.len() as c_int,
            )
        };
        write_lame_bytes(&mut writer, &mp3, count)?;
    }
    // SAFETY: the buffer has at least the 7200 writable bytes required by LAME.
    let count = unsafe { flush(handle.state.as_ptr(), mp3.as_mut_ptr(), mp3.len() as c_int) };
    write_lame_bytes(&mut writer, &mp3, count)?;
    // SAFETY: the buffer is writable, and the encoder has been flushed.
    let count = unsafe { tag(handle.state.as_ptr(), mp3.as_mut_ptr(), mp3.len()) };
    if count == 0 || count > mp3.len() {
        return Err("lame could not write gapless playback metadata".into());
    }
    // ID3 is disabled above, so the reserved metadata frame starts at byte 0.
    writer.seek(SeekFrom::Start(0)).map_err(export_error)?;
    writer.write_all(&mp3[..count]).map_err(export_error)?;
    writer.flush().map_err(export_error)
}

fn write_lame_bytes(writer: &mut impl Write, buffer: &[u8], count: c_int) -> Result<(), String> {
    let count = usize::try_from(count).map_err(|_| format!("lame encode error {count}"))?;
    let encoded = buffer.get(..count).ok_or("invalid lame output length")?;
    writer.write_all(encoded).map_err(export_error)
}
