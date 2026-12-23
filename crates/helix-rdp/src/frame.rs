//! The binary messages to the webview (little-endian, byte 0 is the type), the damage
//! list and the credit that keeps at most one frame in flight.

use crate::size::DesktopSize;

pub const MSG_FRAME: u8 = 1;
pub const MSG_DESKTOP_SIZE: u8 = 2;
pub const MSG_CURSOR: u8 = 3;
pub const MSG_CURSOR_HIDDEN: u8 = 4;
pub const MSG_CURSOR_DEFAULT: u8 = 5;
pub const MSG_CLIPBOARD_UNAVAILABLE: u8 = 6;

/// More rectangles than this are sent as their bounding box.
pub const MAX_RECTS: usize = 32;
/// Rectangles that cover more than this share (percent) of their bounding box are sent
/// as the bounding box.
pub const COVER_PERCENT: u64 = 60;
/// The damage list never grows beyond this; then it collapses to its bounding box.
const MAX_PENDING: usize = 1024;

/// A rectangle in desktop pixels; `x + w` and `y + h` are exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    /// From IronRDP's inclusive rectangle, clipped to the desktop; `None` when nothing
    /// is left.
    pub fn from_inclusive(
        left: u16,
        top: u16,
        right: u16,
        bottom: u16,
        size: DesktopSize,
    ) -> Option<Self> {
        let right = u32::from(right).min(u32::from(size.width).saturating_sub(1));
        let bottom = u32::from(bottom).min(u32::from(size.height).saturating_sub(1));
        if u32::from(left) > right || u32::from(top) > bottom {
            return None;
        }
        Some(Self {
            x: left,
            y: top,
            w: u16::try_from(right - u32::from(left) + 1).ok()?,
            h: u16::try_from(bottom - u32::from(top) + 1).ok()?,
        })
    }

    pub fn full(size: DesktopSize) -> Self {
        Self {
            x: 0,
            y: 0,
            w: size.width,
            h: size.height,
        }
    }

    fn right(self) -> u32 {
        u32::from(self.x) + u32::from(self.w)
    }

    fn bottom(self) -> u32 {
        u32::from(self.y) + u32::from(self.h)
    }

    fn area(self) -> u64 {
        u64::from(self.w) * u64::from(self.h)
    }

    fn overlaps(self, other: Self) -> bool {
        u32::from(self.x) < other.right()
            && u32::from(other.x) < self.right()
            && u32::from(self.y) < other.bottom()
            && u32::from(other.y) < self.bottom()
    }

    fn contains(self, other: Self) -> bool {
        self.x <= other.x
            && self.y <= other.y
            && other.right() <= self.right()
            && other.bottom() <= self.bottom()
    }

    fn union(self, other: Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        Self {
            x,
            y,
            w: u16::try_from(self.right().max(other.right()) - u32::from(x))
                .expect("within the desktop"),
            h: u16::try_from(self.bottom().max(other.bottom()) - u32::from(y))
                .expect("within the desktop"),
        }
    }
}

fn bounding_box(rects: &[Rect]) -> Option<Rect> {
    rects.iter().copied().reduce(Rect::union)
}

/// The parts of the desktop that changed since the last frame.
#[derive(Debug, Default)]
pub struct Damage {
    rects: Vec<Rect>,
}

impl Damage {
    pub fn add(&mut self, rect: Rect) {
        if self.rects.iter().any(|r| r.contains(rect)) {
            return;
        }
        self.rects.push(rect);
        if self.rects.len() > MAX_PENDING {
            self.rects = bounding_box(&self.rects).into_iter().collect();
        }
    }

    /// The whole desktop changed (a new size, a reactivation).
    pub fn full(&mut self, size: DesktopSize) {
        self.rects = vec![Rect::full(size)];
    }

    pub fn clear(&mut self) {
        self.rects.clear();
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    /// Takes the rectangles of the next frame: overlapping ones merged, and one bounding
    /// box when more than 32 remain or when they cover more than 60 % of their bounding
    /// box.
    pub fn take(&mut self) -> Vec<Rect> {
        let mut rects = std::mem::take(&mut self.rects);
        let mut merged = true;
        while merged {
            merged = false;
            'outer: for i in 0..rects.len() {
                for j in i + 1..rects.len() {
                    if rects[i].overlaps(rects[j]) {
                        let other = rects.swap_remove(j);
                        rects[i] = rects[i].union(other);
                        merged = true;
                        break 'outer;
                    }
                }
            }
        }
        let Some(bbox) = bounding_box(&rects) else {
            return rects;
        };
        let covered: u64 = rects.iter().map(|r| r.area()).sum();
        if rects.len() > MAX_RECTS || covered * 100 > bbox.area() * COVER_PERCENT {
            vec![bbox]
        } else {
            rects
        }
    }
}

/// Type 1: `u16 n`, then per rectangle `u16 x, y, w, h` and its RGBA rows, taken from an
/// RGBA framebuffer with `stride` bytes per row. Alpha is always 255: `DecodedImage`
/// starts transparent, and the server never sends alpha.
pub fn encode_frame(rects: &[Rect], rgba: &[u8], stride: usize) -> Vec<u8> {
    let bytes: usize = rects
        .iter()
        .map(|r| 8 + usize::from(r.w) * usize::from(r.h) * 4)
        .sum();
    let mut out = Vec::with_capacity(3 + bytes);
    out.push(MSG_FRAME);
    out.extend_from_slice(
        &u16::try_from(rects.len())
            .expect("at most 32 rectangles")
            .to_le_bytes(),
    );
    for r in rects {
        for v in [r.x, r.y, r.w, r.h] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        let row_bytes = usize::from(r.w) * 4;
        for row in usize::from(r.y)..usize::from(r.y) + usize::from(r.h) {
            let start = row * stride + usize::from(r.x) * 4;
            let at = out.len();
            out.extend_from_slice(&rgba[start..start + row_bytes]);
            for alpha in out[at + 3..].iter_mut().step_by(4) {
                *alpha = 255;
            }
        }
    }
    out
}

/// Type 2: the new desktop size.
pub fn encode_desktop_size(size: DesktopSize) -> Vec<u8> {
    let mut out = vec![MSG_DESKTOP_SIZE];
    out.extend_from_slice(&size.width.to_le_bytes());
    out.extend_from_slice(&size.height.to_le_bytes());
    out
}

/// Type 3: a cursor bitmap (straight RGBA) with its hotspot.
pub fn encode_cursor(width: u16, height: u16, hot_x: u16, hot_y: u16, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(9 + rgba.len());
    out.push(MSG_CURSOR);
    for v in [width, height, hot_x, hot_y] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(rgba);
    out
}

/// At most one frame without an ack; a new desktop size waits until the frame before it
/// is acked, so an old frame never lands on a resized canvas.
#[derive(Debug, Default)]
pub struct Credit {
    in_flight: bool,
    pending_size: Option<DesktopSize>,
}

impl Credit {
    /// Whether a frame may go now: nothing in flight and no size change waiting.
    pub fn may_send_frame(&self) -> bool {
        !self.in_flight && self.pending_size.is_none()
    }

    pub fn frame_sent(&mut self) {
        self.in_flight = true;
    }

    pub fn ack(&mut self) {
        self.in_flight = false;
    }

    /// The desktop got a new size; the last one wins.
    pub fn resized(&mut self, size: DesktopSize) {
        self.pending_size = Some(size);
    }

    /// The new size, once no frame is in flight.
    pub fn take_size(&mut self) -> Option<DesktopSize> {
        if self.in_flight {
            None
        } else {
            self.pending_size.take()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: DesktopSize = DesktopSize {
        width: 1920,
        height: 1080,
    };

    fn r(x: u16, y: u16, w: u16, h: u16) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn inclusive_rectangles_are_converted_and_clipped() {
        assert_eq!(
            Rect::from_inclusive(0, 0, 63, 63, DESKTOP),
            Some(r(0, 0, 64, 64))
        );
        assert_eq!(
            Rect::from_inclusive(1900, 1070, 1983, 1087, DESKTOP),
            Some(r(1900, 1070, 20, 10))
        );
        assert_eq!(Rect::from_inclusive(1920, 0, 1930, 10, DESKTOP), None);
        assert_eq!(Rect::from_inclusive(5, 5, 4, 5, DESKTOP), None);
    }

    #[test]
    fn overlapping_rectangles_merge_and_separate_ones_stay() {
        let mut damage = Damage::default();
        damage.add(r(0, 0, 10, 10));
        damage.add(r(5, 5, 10, 10));
        damage.add(r(500, 500, 10, 10));
        assert_eq!(damage.take(), vec![r(0, 0, 15, 15), r(500, 500, 10, 10)]);
        assert!(damage.is_empty());
    }

    #[test]
    fn a_contained_rectangle_is_dropped() {
        let mut damage = Damage::default();
        damage.add(r(0, 0, 100, 100));
        damage.add(r(10, 10, 5, 5));
        assert_eq!(damage.take(), vec![r(0, 0, 100, 100)]);
    }

    #[test]
    fn many_rectangles_become_the_bounding_box() {
        let mut damage = Damage::default();
        for i in 0..33 {
            damage.add(r(i * 20, 0, 10, 10));
        }
        assert_eq!(damage.take(), vec![r(0, 0, 32 * 20 + 10, 10)]);
        for i in 0..32 {
            damage.add(r(i * 20, 0, 10, 10));
        }
        assert_eq!(damage.take().len(), 32);
    }

    #[test]
    fn dense_rectangles_become_the_bounding_box() {
        let mut damage = Damage::default();
        // 2 × 100 of 210 wide: 95 % covered.
        damage.add(r(0, 0, 100, 10));
        damage.add(r(110, 0, 100, 10));
        assert_eq!(damage.take(), vec![r(0, 0, 210, 10)]);
        // 2 × 10 of 1000 wide: 2 % covered.
        damage.add(r(0, 0, 10, 10));
        damage.add(r(990, 0, 10, 10));
        assert_eq!(damage.take(), vec![r(0, 0, 10, 10), r(990, 0, 10, 10)]);
    }

    #[test]
    fn the_frame_layout_is_exact() {
        // A 4×2 framebuffer whose pixel (x, y) is [x, y, 7, 0]: alpha becomes 255.
        let stride = 4 * 4;
        let rgba: Vec<u8> = (0..2u8)
            .flat_map(|y| (0..4u8).flat_map(move |x| [x, y, 7, 0]))
            .collect();
        let msg = encode_frame(&[r(1, 0, 2, 2)], &rgba, stride);
        let mut expected = vec![1, 1, 0];
        expected.extend_from_slice(&[1, 0, 0, 0, 2, 0, 2, 0]);
        expected.extend_from_slice(&[1, 0, 7, 255, 2, 0, 7, 255]);
        expected.extend_from_slice(&[1, 1, 7, 255, 2, 1, 7, 255]);
        assert_eq!(msg, expected);
    }

    #[test]
    fn transparent_pixels_become_opaque() {
        // DecodedImage starts with alpha 0; the webview must still see every pixel.
        let rgba = [10, 20, 30, 0, 40, 50, 60, 0, 70, 80, 90, 128, 1, 2, 3, 255];
        let msg = encode_frame(&[r(0, 0, 2, 2)], &rgba, 2 * 4);
        let pixels = &msg[3 + 8..];
        assert_eq!(
            pixels,
            [
                10, 20, 30, 255, 40, 50, 60, 255, 70, 80, 90, 255, 1, 2, 3, 255
            ]
        );
    }

    #[test]
    fn small_messages_are_exact() {
        assert_eq!(
            encode_desktop_size(DesktopSize {
                width: 1920,
                height: 1080
            }),
            vec![2, 0x80, 0x07, 0x38, 0x04]
        );
        assert_eq!(
            encode_cursor(1, 1, 0, 0, &[9, 8, 7, 6]),
            vec![3, 1, 0, 1, 0, 0, 0, 0, 0, 9, 8, 7, 6]
        );
    }

    #[test]
    fn only_one_frame_is_in_flight() {
        let mut credit = Credit::default();
        assert!(credit.may_send_frame());
        credit.frame_sent();
        assert!(!credit.may_send_frame());
        credit.ack();
        assert!(credit.may_send_frame());
        // A stray ack changes nothing.
        credit.ack();
        assert!(credit.may_send_frame());
    }

    #[test]
    fn a_new_size_waits_for_the_ack() {
        let small = DesktopSize {
            width: 800,
            height: 600,
        };
        let mut credit = Credit::default();
        credit.frame_sent();
        credit.resized(small);
        credit.resized(DESKTOP);
        assert_eq!(credit.take_size(), None);
        assert!(!credit.may_send_frame());
        credit.ack();
        assert!(!credit.may_send_frame(), "the size goes first");
        assert_eq!(credit.take_size(), Some(DESKTOP));
        assert_eq!(credit.take_size(), None);
        assert!(credit.may_send_frame());
    }
}
