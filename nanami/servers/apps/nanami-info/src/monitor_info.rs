//! Keep EDID advertisements separate from modes the current link can drive.
use core::fmt::Write;
use nanami_client::gfx::display::{transaction::*, *};
use nanami_runtime::{RequestError, Word};

// Bound both RPCs and output in the terminal's 2 KiB response.
const PAGE: Word = 10;

pub fn index(arg: Option<&[u8]>) -> Result<Word, RequestError> {
    let Some(bytes) = arg else {
        return Ok(0);
    };
    if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
        return Err(RequestError::InvalidArgument);
    }
    bytes.iter().try_fold(0usize, |n, &b| {
        n.checked_mul(10)
            .and_then(|n| n.checked_add((b - b'0') as Word))
            .ok_or(RequestError::InvalidArgument)
    })
}

pub fn scanout(
    out: &mut impl Write,
    features: u64,
    mut query: impl FnMut(u32) -> Result<Option<Mode>, RequestError>,
) -> Result<(), RequestError> {
    let _ = writeln!(
        out,
        "  Driver cursor={} queued flip={} modeset={}",
        features & HARDWARE_CURSOR != 0,
        features & QUEUED_SCANOUT != 0,
        features & MODESET != 0,
    );
    if features & MODESET != 0 {
        // Mode zero is current. The caller already printed its measured rate.
        for index in 1..=PAGE as u32 {
            let Some(mode) = query(index)? else {
                return Ok(());
            };
            let rate = mode.refresh_millihz;
            let _ = writeln!(
                out,
                "  Selectable {}x{} {}.{:03} Hz",
                mode.width,
                mode.height,
                rate / 1000,
                rate % 1000,
            );
        }
        if query(PAGE as u32 + 1)?.is_some() {
            let _ = writeln!(out, "  Additional driver modes omitted");
        }
    }
    Ok(())
}

pub fn monitor(
    out: &mut impl Write,
    ordinal: Word,
    info: ConnectorInfo,
    start: Word,
    mut query: impl FnMut(Word) -> Result<Option<Timing>, RequestError>,
) -> Result<(), RequestError> {
    let kind = match info.kind {
        CONNECTOR_HDMI => "HDMI",
        CONNECTOR_DVI => "DVI",
        CONNECTOR_DP => "DisplayPort",
        CONNECTOR_EDP => "eDP",
        _ => return Err(RequestError::Protocol),
    };
    let _ = writeln!(
        out,
        "  Connector {} {} id={} pipe={} active={}",
        ordinal,
        kind,
        info.id,
        info.pipe,
        info.flags & CONNECTOR_ACTIVE != 0,
    );
    if info.flags & CONNECTOR_EDID_VALID == 0 {
        let _ = writeln!(out, "  EDID unavailable");
        return Ok(());
    }
    let count = info.mode_count as Word;
    let suffix = if info.flags & CONNECTOR_EDID_TRUNCATED != 0 {
        " (truncated)"
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "  EDID {} bytes{} advertises {} timings",
        info.edid_bytes, suffix, count,
    );
    if start != 0 && start >= count {
        return Err(RequestError::InvalidArgument);
    }
    let end = (start + PAGE).min(count);
    for i in start..end {
        let timing = query(i)?.ok_or(RequestError::Protocol)?;
        let rate = timing.nominal_millihz().ok_or(RequestError::Protocol)?;
        let preferred = if timing.flags & MODE_PREFERRED != 0 {
            " preferred"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "  {:>2}  {}x{} {}.{:03} Hz  {} kHz{}",
            i,
            timing.hactive,
            timing.vactive,
            rate / 1000,
            rate % 1000,
            timing.clock_khz,
            preferred,
        );
    }
    if end < count {
        let _ = writeln!(
            out,
            "  Next page with nanami-info display --monitor {} {}",
            ordinal, end
        );
    }
    Ok(())
}
