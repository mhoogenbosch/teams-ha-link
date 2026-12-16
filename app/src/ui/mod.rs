//! Window content that does not depend on Windows: the theme, the header and the Status
//! view. It lives in the library so the layout is checked (and can be rendered to PNG)
//! headlessly in tests on every platform.

pub mod theme;
pub mod views;

#[cfg(test)]
mod render_tests;
