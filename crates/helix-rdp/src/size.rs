use serde::{Deserialize, Serialize};

/// A desktop size in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DesktopSize {
    pub width: u16,
    pub height: u16,
}

/// The smallest and largest side a server may be asked for (MS-RDPEDISP 2.2.2.2.1).
pub const MIN_SIDE: u32 = 200;
pub const MAX_SIDE: u32 = 8192;

/// The scales (percent) Helix asks for; Windows knows these steps.
pub const SCALES: [u32; 5] = [100, 125, 150, 175, 200];

/// The size to ask the server for: both sides within 200..=8192 and the width even.
/// `None` when a side is 0 (a hidden tab): such a size is ignored.
pub fn clamp_size(width: u32, height: u32) -> Option<DesktopSize> {
    if width == 0 || height == 0 {
        return None;
    }
    let width = width.clamp(MIN_SIDE, MAX_SIDE) & !1;
    let height = height.clamp(MIN_SIDE, MAX_SIDE);
    Some(DesktopSize {
        width: u16::try_from(width).expect("at most 8192"),
        height: u16::try_from(height).expect("at most 8192"),
    })
}

/// The supported scale nearest to `scale` (a tie goes to the smaller one).
pub fn clamp_scale(scale: u32) -> u32 {
    *SCALES
        .iter()
        .min_by_key(|s| s.abs_diff(scale))
        .expect("SCALES is not empty")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn size(width: u16, height: u16) -> Option<DesktopSize> {
        Some(DesktopSize { width, height })
    }

    #[test]
    fn sizes_are_clamped_and_the_width_is_even() {
        assert_eq!(clamp_size(1920, 1080), size(1920, 1080));
        assert_eq!(clamp_size(1921, 1081), size(1920, 1081));
        assert_eq!(clamp_size(10, 150), size(200, 200));
        assert_eq!(clamp_size(201, 201), size(200, 201));
        assert_eq!(clamp_size(9000, 9000), size(8192, 8192));
        assert_eq!(clamp_size(8191, 8191), size(8190, 8191));
    }

    #[test]
    fn a_hidden_tab_has_no_size() {
        assert_eq!(clamp_size(0, 0), None);
        assert_eq!(clamp_size(0, 600), None);
        assert_eq!(clamp_size(800, 0), None);
    }

    #[test]
    fn scales_snap_to_the_supported_steps() {
        assert_eq!(clamp_scale(100), 100);
        assert_eq!(clamp_scale(110), 100);
        assert_eq!(clamp_scale(113), 125);
        assert_eq!(clamp_scale(144), 150);
        assert_eq!(clamp_scale(0), 100);
        assert_eq!(clamp_scale(300), 200);
    }
}
