//! `jblock-heap` — HPROF heap dump parsing and analysis.
//!
//! Pure Rust so everything is testable with `cargo test` on the host; the
//! wasm bindings live in [`wasm`] and are compiled only for `target_family =
//! "wasm"` (wasm32 today, wasm64 later — see D14 in
//! `docs/design/hprof-large-file-performance.md`).
//!
//! Index data uses explicit integer widths (`u32` / `u64`), never `usize`, so
//! the same code and on-disk layouts work for wasm32, wasm64 and the host.

pub mod gz;
pub mod hprof;
pub mod dominator;
pub mod estimate;
pub mod idmap;
pub mod index;
pub mod inspect;
pub mod report;
pub mod source;
pub mod summary;
pub mod suspects;
pub mod symbols;
pub mod threadleaks;
pub mod threads;
#[cfg(test)]
mod testutil;
pub mod util;
#[cfg(target_family = "wasm")]
mod wasm;

/// Crate version, exposed to the web page and the CLI for diagnostics.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    #[test]
    fn heap_crate_version_is_set() {
        assert!(!super::VERSION.is_empty());
    }
}
