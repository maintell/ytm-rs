//! The desktop app: everything is in the library (`src/lib.rs`, the crate root, which
//! is what Android loads), and this is the binary around [`ytm_rs::run`].

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> eframe::Result {
    ytm_rs::run(None)
}