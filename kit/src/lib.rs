//! Shared motion and platform support for small Windows widgets.

pub mod motion;
pub mod platform;
pub mod scene;
pub mod scroll;

#[cfg(test)]
macro_rules! renderer_tests {
    () => {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/renderer_tests.rs"));
    };
}
pub mod renderer;
#[cfg(test)]
macro_rules! shell_tests {
    () => {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/shell_tests.rs"));
    };
}
pub mod offscreen;
pub mod shell;
pub mod text;
pub mod window;
