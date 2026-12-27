use windows_sys::Win32::Foundation::{POINT, RECT};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    IDC_SIZENESW, IDC_SIZENS, IDC_SIZENWSE, IDC_SIZEWE,
};

use super::detect::{rect_height, rect_width};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ResizeHandle {
    NorthWest,
    North,
    NorthEast,
    East,
    SouthEast,
    South,
    SouthWest,
    West,
}

pub(super) fn rect_from_points(a: POINT, b: POINT) -> RECT {
    RECT {
        left: a.x.min(b.x),
        top: a.y.min(b.y),
        right: a.x.max(b.x),
        bottom: a.y.max(b.y),
    }
}

pub(super) fn handle_points(rc: RECT) -> [(ResizeHandle, POINT); 8] {
    let mx = (rc.left + rc.right) / 2;
    let my = (rc.top + rc.bottom) / 2;
    [
        (
            ResizeHandle::NorthWest,
            POINT {
                x: rc.left,
                y: rc.top,
            },
        ),
        (ResizeHandle::North, POINT { x: mx, y: rc.top }),
        (
            ResizeHandle::NorthEast,
            POINT {
                x: rc.right,
                y: rc.top,
            },
        ),
        (ResizeHandle::East, POINT { x: rc.right, y: my }),
        (
            ResizeHandle::SouthEast,
            POINT {
                x: rc.right,
                y: rc.bottom,
            },
        ),
        (
            ResizeHandle::South,
            POINT {
                x: mx,
                y: rc.bottom,
            },
        ),
        (
            ResizeHandle::SouthWest,
            POINT {
                x: rc.left,
                y: rc.bottom,
            },
        ),
        (ResizeHandle::West, POINT { x: rc.left, y: my }),
    ]
}

pub(super) fn hit_test_handle(rc: RECT, pt: POINT, radius: i32) -> Option<ResizeHandle> {
    // 小矩形或长图缩略预览中命中范围可能重叠，优先选最近的控制点。
    handle_points(rc)
        .into_iter()
        .filter_map(|(handle, hp)| {
            let dx = (pt.x - hp.x).abs();
            let dy = (pt.y - hp.y).abs();
            (dx <= radius && dy <= radius).then(|| (handle, dx * dx + dy * dy))
        })
        .min_by_key(|(_, distance)| *distance)
        .map(|(handle, _)| handle)
}

pub(super) fn apply_resize(orig: RECT, handle: ResizeHandle, pt: POINT, bounds: RECT) -> RECT {
    let px = pt.x.clamp(bounds.left, bounds.right);
    let py = pt.y.clamp(bounds.top, bounds.bottom);
    let mut left = orig.left;
    let mut top = orig.top;
    let mut right = orig.right;
    let mut bottom = orig.bottom;

    match handle {
        ResizeHandle::NorthWest => {
            left = px;
            top = py;
        }
        ResizeHandle::North => {
            top = py;
        }
        ResizeHandle::NorthEast => {
            right = px;
            top = py;
        }
        ResizeHandle::East => {
            right = px;
        }
        ResizeHandle::SouthEast => {
            right = px;
            bottom = py;
        }
        ResizeHandle::South => {
            bottom = py;
        }
        ResizeHandle::SouthWest => {
            left = px;
            bottom = py;
        }
        ResizeHandle::West => {
            left = px;
        }
    }

    RECT {
        left: left.min(right),
        top: top.min(bottom),
        right: left.max(right),
        bottom: top.max(bottom),
    }
}

pub(super) fn apply_move(orig: RECT, down_pt: POINT, cur_pt: POINT, bounds: RECT) -> RECT {
    let w = rect_width(orig);
    let h = rect_height(orig);
    let dx = cur_pt.x - down_pt.x;
    let dy = cur_pt.y - down_pt.y;
    let max_left = (bounds.right - w).max(bounds.left);
    let max_top = (bounds.bottom - h).max(bounds.top);
    let left = (orig.left + dx).clamp(bounds.left, max_left);
    let top = (orig.top + dy).clamp(bounds.top, max_top);
    RECT {
        left,
        top,
        right: left + w,
        bottom: top + h,
    }
}

impl ResizeHandle {
    pub fn cursor(self) -> *const u16 {
        match self {
            Self::NorthWest | Self::SouthEast => IDC_SIZENWSE,
            Self::NorthEast | Self::SouthWest => IDC_SIZENESW,
            Self::North | Self::South => IDC_SIZENS,
            Self::East | Self::West => IDC_SIZEWE,
        }
    }

    pub fn position(self, rect: RECT) -> POINT {
        handle_points(rect)
            .into_iter()
            .find(|(h, _)| *h == self)
            .unwrap()
            .1
    }
}
