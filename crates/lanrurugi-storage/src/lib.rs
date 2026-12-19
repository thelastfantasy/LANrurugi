#![allow(
    clippy::disallowed_methods,
    reason = "resource-owner: redis-conn, fs-write"
)]

pub mod activity;
pub mod activity_dedup;
pub mod api_tokens;
pub mod archive_split_suggestions;
pub mod archive_successors;
pub mod bookmarks;
pub mod bootstrap;
pub mod device_info;
pub mod diagnostics;
pub mod download_queue;
pub mod fsutil;
pub mod grouping_labels;
pub mod id;
pub mod ignored_group_suggestions;
pub mod keys;
pub mod paths;
pub mod plugin_options;
pub mod plugin_settings;
pub mod read_stats;
pub mod rebuild;
pub mod recommend_cache;
pub mod record_lock;
pub mod recycle;
pub mod redis;
pub mod refresh_tokens;
pub mod repository;
pub mod search_history;
pub mod shares;
pub mod sidecar;
pub mod subscriptions;
pub mod tag_registry;
pub mod test_support;
pub mod thumbnail_failures;
pub mod tidy_tags;
pub mod upload_folders;
pub mod user_preferences;
