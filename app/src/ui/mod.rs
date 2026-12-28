//! Window content that does not depend on Windows: the theme, the menu, every page, the
//! settings-field rules and the check of fonts read from the PC. It lives in the library so
//! the layout is checked (and can be rendered to PNG) headlessly in tests on every platform.

pub mod fields;
pub mod forms;
pub mod sysfont;
pub mod theme;
pub mod views;

#[cfg(test)]
mod render_tests;
