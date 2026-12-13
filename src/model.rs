use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Cursor,
    Window,
    Region,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Dim,
    Blur,
    Blackout,
}

impl Effect {
    pub fn name(self) -> &'static str {
        match self {
            Self::Dim => "Dim",
            Self::Blur => "Blur",
            Self::Blackout => "Blackout",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorShape {
    #[default]
    Rectangle,
    Square,
}

impl CursorShape {
    pub fn aspect_ratio(self) -> f32 {
        match self {
            Self::Rectangle => 0.62,
            Self::Square => 1.0,
        }
    }
}

pub const KEYS: [(&str, &[u16]); 7] = [
    ("Control", &[59, 62]),
    ("Option", &[58, 61]),
    ("Shift", &[56, 60]),
    ("Command", &[55, 54]),
    ("Space", &[49]),
    ("F6", &[97]),
    ("F8", &[100]),
];

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub effect: Effect,
    pub dim: u8,
    pub blur: u8,
    pub size: u16,
    pub cursor_shape: CursorShape,
    pub keys: [usize; 2],
    pub escape_ms: u16,
    pub double_escape: bool,
    pub outside_click: bool,
    pub last_region: Option<Rect>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            effect: Effect::Dim,
            dim: 74,
            blur: 82,
            size: 360,
            cursor_shape: CursorShape::default(),
            keys: [0, 1],
            escape_ms: 220,
            double_escape: true,
            outside_click: false,
            last_region: None,
        }
    }
}

impl Settings {
    pub fn strength(self) -> u8 {
        match self.effect {
            Effect::Dim => self.dim,
            Effect::Blur => self.blur,
            Effect::Blackout => 100,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rect {
    pub left: f64,
    pub bottom: f64,
    pub right: f64,
    pub top: f64,
}

impl Rect {
    pub fn new(left: f64, bottom: f64, right: f64, top: f64) -> Self {
        Self {
            left,
            bottom,
            right,
            top,
        }
    }

    pub fn between(a: Point, b: Point) -> Self {
        Self::new(a.x.min(b.x), a.y.min(b.y), a.x.max(b.x), a.y.max(b.y))
    }

    pub fn cursor(center: Point, width: f64, shape: CursorShape) -> Self {
        let height = width * f64::from(shape.aspect_ratio());
        Self::new(
            center.x - width / 2.0,
            center.y - height / 2.0,
            center.x + width / 2.0,
            center.y + height / 2.0,
        )
    }

    pub fn width(self) -> f64 {
        self.right - self.left
    }
    pub fn height(self) -> f64 {
        self.top - self.bottom
    }
    pub fn measurable(self) -> bool {
        self.width() >= 12.0 && self.height() >= 12.0
    }

    pub fn contains(self, point: Point) -> bool {
        point.x >= self.left && point.x < self.right && point.y >= self.bottom && point.y < self.top
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let rect = Self::new(
            self.left.max(other.left),
            self.bottom.max(other.bottom),
            self.right.min(other.right),
            self.top.min(other.top),
        );
        (rect.width() > 0.0 && rect.height() > 0.0).then_some(rect)
    }
}

#[derive(Default)]
pub struct DoubleEscape {
    held: bool,
    last_press: Option<Instant>,
}

impl DoubleEscape {
    pub fn reset(&mut self, down: bool) {
        self.held = down;
        self.last_press = None;
    }

    pub fn update(&mut self, down: bool, now: Instant, gap: Duration) -> bool {
        let fresh = down && !self.held;
        self.held = down;
        if !fresh {
            return false;
        }
        let double = self
            .last_press
            .is_some_and(|last| now.duration_since(last) <= gap);
        self.last_press = if double { None } else { Some(now) };
        double
    }
}

#[derive(Default)]
pub struct Selection {
    anchor: Option<Point>,
    held: bool,
}

impl Selection {
    pub fn is_drawing(&self) -> bool {
        self.anchor.is_some()
    }

    pub fn update(&mut self, held: bool, cursor: Point) -> Option<Rect> {
        let was_held = std::mem::replace(&mut self.held, held);
        match (was_held, held) {
            (false, true) => {
                self.anchor = Some(cursor);
                None
            }
            (true, false) => self
                .anchor
                .take()
                .map(|anchor| Rect::between(anchor, cursor))
                .filter(|region| region.measurable()),
            _ => None,
        }
    }

    pub fn preview(&self, cursor: Point) -> Option<Rect> {
        self.anchor
            .map(|anchor| Rect::between(anchor, cursor))
            .filter(|region| region.measurable())
    }

    pub fn cancel(&mut self) {
        self.anchor = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_requires_two_distinct_presses_within_setting() {
        let mut escape = DoubleEscape::default();
        let start = Instant::now();
        let gap = Duration::from_millis(u64::from(Settings::default().escape_ms));
        assert!(!escape.update(true, start, gap));
        assert!(!escape.update(true, start + Duration::from_millis(100), gap));
        assert!(!escape.update(false, start + Duration::from_millis(160), gap));
        assert!(!escape.update(true, start + Duration::from_millis(250), gap));
        assert!(!escape.update(false, start + Duration::from_millis(270), gap));
        assert!(escape.update(true, start + Duration::from_millis(400), gap));
    }

    #[test]
    fn regions_commit_on_release_and_cancel_cleanly() {
        let mut selection = Selection::default();
        let start = Point { x: 80.0, y: 30.0 };
        let end = Point { x: -50.0, y: 80.0 };
        let expected = Rect::new(-50.0, 30.0, 80.0, 80.0);
        assert_eq!(selection.update(true, start), None);
        assert_eq!(selection.preview(end), Some(expected));
        assert_eq!(selection.update(false, end), Some(expected));
        selection.update(true, start);
        selection.cancel();
        assert_eq!(selection.update(false, end), None);
        selection.update(true, start);
        assert_eq!(selection.update(false, start), None);
    }

    #[test]
    fn spotlight_clips_cleanly_across_display_edges() {
        let screen = Rect::new(-100.0, 0.0, 0.0, 100.0);
        let hole = Rect::new(-30.0, 30.0, 40.0, 80.0);
        assert_eq!(
            screen.intersection(hole),
            Some(Rect::new(-30.0, 30.0, 0.0, 80.0))
        );
        assert_eq!(screen.intersection(screen), Some(screen));
        assert_eq!(screen.intersection(Rect::new(0.0, 0.0, 80.0, 100.0)), None);
    }

    #[test]
    fn older_settings_keep_escape_enabled_and_outside_click_opt_in() {
        let settings: Settings = ron::from_str("(escape_ms:200)").unwrap();
        assert_eq!(settings.escape_ms, 200);
        assert!(settings.double_escape);
        assert!(!settings.outside_click);
    }

    #[test]
    fn follow_cursor_uses_the_selected_shape_and_stays_centered() {
        let center = Point {
            x: 300.0,
            y: -200.0,
        };
        let square = Rect::cursor(center, 100.0, CursorShape::Square);
        let rectangle = Rect::cursor(center, 100.0, CursorShape::Rectangle);
        assert_eq!(square, Rect::new(250.0, -250.0, 350.0, -150.0));
        assert_eq!(rectangle.width(), 100.0);
        assert!((rectangle.height() - 62.0).abs() < 0.001);
        assert_eq!(rectangle.top + rectangle.bottom, 2.0 * center.y);
    }

    #[test]
    fn custom_keys_and_last_pinned_region_round_trip() {
        let settings = Settings {
            keys: [2, 6],
            cursor_shape: CursorShape::Square,
            last_region: Some(Rect::new(-450.0, 80.0, -120.0, 540.0)),
            ..Settings::default()
        };
        let saved = ron::to_string(&settings).unwrap();
        let restored: Settings = ron::from_str(&saved).unwrap();
        assert_eq!(restored.keys, settings.keys);
        assert_eq!(restored.cursor_shape, CursorShape::Square);
        assert_eq!(restored.last_region, settings.last_region);
    }

    #[test]
    fn only_points_outside_the_spotlight_count_as_outside() {
        let hole = Rect::new(-100.0, 20.0, 300.0, 200.0);
        assert!(hole.contains(Point { x: -100.0, y: 20.0 }));
        assert!(hole.contains(Point { x: 299.0, y: 199.0 }));
        assert!(!hole.contains(Point { x: 300.0, y: 199.0 }));
        assert!(!hole.contains(Point { x: 0.0, y: 10.0 }));
    }
}
