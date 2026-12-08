//! Design tokens. Values sit on a 4 px grid.

/// Spacing scale in logical pixels.
pub mod space {
    /// 4 px
    pub const XS: f32 = 4.0;
    /// 8 px
    pub const SM: f32 = 8.0;
    /// 12 px
    pub const MD: f32 = 12.0;
    /// 16 px
    pub const LG: f32 = 16.0;
    /// 24 px
    pub const XL: f32 = 24.0;
    /// 32 px
    pub const XXL: f32 = 32.0;
}

/// Type scale in logical pixels.
pub mod text {
    /// Captions and hints.
    pub const CAPTION: f32 = 12.0;
    /// Body text.
    pub const BODY: f32 = 15.0;
    /// Section titles.
    pub const TITLE: f32 = 20.0;
    /// Screen headings.
    pub const DISPLAY: f32 = 30.0;
}

/// Corner radii.
pub mod radius {
    /// Inputs, messages and small controls.
    pub const SM: f32 = 6.0;
    /// Cards and panels.
    pub const MD: f32 = 10.0;
}
