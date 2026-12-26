//! One decoded picture, which the decoder hands to the window.

/// Full-size brightness (`y`) and half-size colour (`u`, `v`), as BT.709 limited range.
#[derive(Clone, Copy)]
pub struct Picture<'a> {
    pub width: u32,
    pub height: u32,
    pub y: &'a [u8],
    pub u: &'a [u8],
    pub v: &'a [u8],
    /// Bytes from one row to the next.
    pub y_stride: usize,
    /// The same, for both `u` and `v`.
    pub uv_stride: usize,
}
