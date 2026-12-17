#![allow(clippy::disallowed_methods, reason = "resource-owner: fs-write")]

pub mod animation;
pub mod archive_format;
pub mod duplicate_cache;
pub mod events;
pub mod fingerprints;
pub mod full_scan;
pub mod handle;
pub mod hashing;
pub mod image_decode;
pub mod jxl;
pub mod page_duplicates;
pub mod patch;
pub mod picture;
pub mod pipeline;
pub mod release_markers;
pub mod relocate;
pub mod resize;
pub mod sidecar_audit;
pub mod thumbnail;
pub mod ugoira;
pub mod watcher;
pub mod webp_convert;
