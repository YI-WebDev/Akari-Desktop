//! Entry point of the Win32 test app. The app itself is in `app.rs`; on any
//! other system this builds to a program that does nothing, so the workspace
//! still compiles there.

#[cfg(windows)]
mod app;

fn main() {
    #[cfg(windows)]
    app::run();
}
