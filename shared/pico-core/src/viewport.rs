//! Opt-in pico-server 1.3.1+ viewport records. Scan borrowed bytes without
//! buffering unrelated OSCs, ANSI, Kitty images or partial UTF-8 characters.
const PREFIX: &[u8] = b"\x1b]777;PawSSH;size;";
pub const MAX_PENDING: usize = PREFIX.len() + b"512;512;1".len();
pub const MAX_COLUMNS: u16 = 512;
pub const MAX_ROWS: u16 = 512;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Step {
    /// Pass the saved prefix and this many current bytes to the next layer.
    Data(usize),
    /// Append the remaining bytes to the prefix and await the next read.
    Pending,
    /// Consume the saved prefix and this many current bytes, then resize.
    Resize {
        consumed: usize,
        cols: u16,
        rows: u16,
        owner: bool,
        grouped: bool,
    },
}

/// One shared fit policy for a preview of a remote grid. The remote terminal
/// never enlarges beyond its own font size.
pub fn fit(width: f32, height: f32, virtual_width: f32, virtual_height: f32) -> f32 {
    (width / virtual_width).min(height / virtual_height).min(1.)
}

/// None means a definite mismatch. Stop at the first BEL, leaving any
/// following data and notices untouched.
fn candidate(input: &[u8], limit: u16) -> Option<Step> {
    let Some(mut rest) = input.strip_prefix(PREFIX) else {
        return PREFIX.starts_with(input).then_some(Step::Pending);
    };
    let mut values = [0u16; 2];
    for (value, max) in values.iter_mut().zip([MAX_COLUMNS, limit]) {
        if rest.first() == Some(&b'0') {
            return None;
        }
        while let Some(&digit) = rest.first().filter(|d| d.is_ascii_digit()) {
            *value = *value * 10 + u16::from(digit - b'0');
            if *value > max {
                return None;
            }
            rest = &rest[1..];
        }
        if rest.is_empty() {
            return Some(Step::Pending);
        }
        if *value == 0 || rest[0] != b';' {
            return None;
        }
        rest = &rest[1..];
    }
    match rest {
        [] | [b'0' | b'1' | b'4' | b'5'] => Some(Step::Pending),
        [owner @ (b'0' | b'1' | b'4' | b'5'), 7, ..] => Some(Step::Resize {
            consumed: input.len() - rest.len() + 2,
            cols: values[0],
            rows: values[1],
            owner: owner & 1 != 0,
            grouped: owner & 4 != 0,
        }),
        _ => None,
    }
}

/// The caller owns the short prefix across reads. This allows the Android
/// reader to retain a fixed byte array, without native handles or callbacks
/// while the JVM pins its input. No copy on the ordinary path.
pub fn next(pending: &[u8], input: &[u8], row_limit: u16) -> Step {
    let limit = row_limit.min(MAX_ROWS);
    if !pending.is_empty() && pending.len() <= MAX_PENDING {
        // A record crossing reads can only continue at the start. Look no
        // further than one record, even for multi-megabyte graphics packets.
        let mut temp = [0; MAX_PENDING + 1];
        let count = input.len().min(temp.len() - pending.len());
        let len = pending.len() + count;
        temp[..pending.len()].copy_from_slice(pending);
        temp[pending.len()..len].copy_from_slice(&input[..count]);
        match candidate(&temp[..len], limit) {
            Some(Step::Pending) => return Step::Pending,
            Some(Step::Resize {
                consumed,
                cols,
                rows,
                owner,
                grouped,
            }) if consumed > pending.len() => {
                return Step::Resize {
                    consumed: consumed - pending.len(),
                    cols,
                    rows,
                    owner,
                    grouped,
                };
            }
            // A failed continuation is data. Retry the *same* input, which
            // may itself start a new valid record.
            _ => {}
        }
    }
    if !input.contains(&0x1b) {
        return Step::Data(input.len());
    }
    for (offset, &byte) in input.iter().enumerate() {
        if byte == 0x1b
            && let Some(step) = candidate(&input[offset..], limit)
        {
            return if offset == 0 && pending.is_empty() {
                step
            } else {
                Step::Data(offset)
            };
        }
    }
    Step::Data(input.len())
}

/// Claim a preview peer on real input in a sibling. The peer's own dimensions
/// travel in a tagged SSH window-change, never on the terminal input stream.
pub fn group_size(grouped: bool, preview: bool, w: u16, h: u16) -> Option<(u16, u16)> {
    (grouped && preview && w < 32768 && h < 32768).then_some((w | 0x8000, h | 0x8000))
}

#[test]
fn group_takeover_is_negotiated() {
    assert_eq!(group_size(true, true, 300, 700), Some((33068, 33468)));
    assert_eq!(group_size(false, true, 300, 700), None);
    assert_eq!(group_size(true, false, 300, 700), None);
    let tag = b"\x1b]777;PawSSH;size;90;29;4\x07";
    for i in 0..tag.len() {
        assert!(matches!(
            next(&tag[..i], &tag[i..], 512),
            Step::Resize {
                grouped: true,
                owner: false,
                ..
            }
        ));
    }
}

#[cfg(feature = "ffi")]
mod ffi {
    use super::*;

    #[unsafe(no_mangle)]
    pub extern "C" fn pico_group_size(flags: i32, width: i32, height: i32) -> u32 {
        let (Ok(w), Ok(h)) = (u16::try_from(width), u16::try_from(height)) else {
            return 0;
        };
        group_size(flags & 4 != 0, flags & 1 == 0, w, h)
            .map_or(0, |(w, h)| (u32::from(w) << 16) | u32::from(h))
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn pico_viewport_fit(width: i32, height: i32, vw: i32, vh: i32) -> f32 {
        fit(width as f32, height as f32, vw as f32, vh as f32)
    }

    /// Returns a literal length, -1 for pending, -2 for a decoded resize or
    /// -3 for a bad call. The resize descriptor is only written for -2.
    ///
    /// # Safety
    /// input and pending point to len and used readable bytes respectively.
    /// result must point to four writable, aligned i32s, separate from both.
    #[unsafe(no_mangle)]
    pub unsafe extern "C" fn pico_viewport_next(
        input: *const u8,
        len: usize,
        pending: *const u8,
        used: usize,
        max_rows: u16,
        result: *mut i32,
    ) -> i32 {
        if input.is_null()
            || pending.is_null()
            || result.is_null()
            || used > MAX_PENDING
            || len > i32::MAX as usize
        {
            return -3;
        }
        // SAFETY: the C shim checks Java array lengths before pinning. Only
        // local stack storage is used for pending bytes and the descriptor.
        let data = unsafe { std::slice::from_raw_parts(input, len) };
        let prefix = unsafe { std::slice::from_raw_parts(pending, used) };
        match next(prefix, data, max_rows) {
            Step::Data(count) => count as i32,
            Step::Pending => -1,
            Step::Resize {
                consumed,
                cols,
                rows,
                owner,
                grouped,
            } => {
                let record = [
                    consumed as i32,
                    i32::from(cols),
                    i32::from(rows),
                    i32::from(owner) | (i32::from(grouped) << 2),
                ];
                // SAFETY: the caller supplies four writable i32 slots.
                unsafe { result.copy_from_nonoverlapping(record.as_ptr(), 4) };
                -2
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_record_at_every_boundary() {
        let tag = b"\x1b]777;PawSSH;size;512;256;0\x07";
        assert_eq!(tag.len(), MAX_PENDING + 1);
        for split in 0..tag.len() {
            if split > 0 {
                assert_eq!(next(&[], &tag[..split], 256), Step::Pending);
            }
            let rest = [&tag[split..], b"\x1b_Ga=T;AAAA\x1b\\"].concat();
            assert_eq!(
                next(&tag[..split], &rest, 256),
                Step::Resize {
                    consumed: tag.len() - split,
                    cols: 512,
                    rows: 256,
                    owner: false,
                    grouped: false,
                }
            );
        }
    }

    #[test]
    fn limits_and_ownership() {
        let tag = b"\x1b]777;PawSSH;size;2;257;1\x07";
        assert_eq!(next(&[], tag, 256), Step::Data(tag.len()));
        assert_eq!(
            next(&[], tag, MAX_ROWS),
            Step::Resize {
                consumed: tag.len(),
                cols: 2,
                rows: 257,
                owner: true,
                grouped: false,
            }
        );
        assert_eq!(next(b"\x1b]", tag, MAX_ROWS), Step::Data(0));
    }

    #[test]
    fn unrelated_escapes_are_one_run() {
        let raw = b"\x1b[0m\x1b_Ga=T;AAAA\x1b\\\x1b]8;;https://example.com\x07";
        assert_eq!(next(&[], raw, 256), Step::Data(raw.len()));
        assert_eq!(next(&raw[..1], &raw[1..], 256), Step::Data(raw.len() - 1));
        assert_eq!(next(b"\x1b", b"\x1b", 256), Step::Data(0));
    }

    #[test]
    fn preview_fits_both_axes() {
        assert_eq!(fit(300., 100., 600., 100.), 0.5);
        assert_eq!(fit(300., 100., 300., 400.), 0.25);
        assert_eq!(fit(300., 100., 200., 100.), 1.);
    }
}
