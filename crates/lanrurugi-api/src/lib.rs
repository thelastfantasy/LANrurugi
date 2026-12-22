pub mod activity;
pub mod api_tokens;
mod archive_replace;
pub mod archive_split;
pub mod archives;
pub mod artist_backfill;
pub mod auth;
pub mod auth_bridge;
pub mod auth_context;
pub mod authz;
pub mod auto_update;
pub mod bench;
pub mod bookmarks;
pub mod categories;
pub mod common;
pub mod cors;
pub mod database;
pub mod deletions;
pub mod device_info;
pub mod diagnostics;
pub mod diagnostics_settings;
pub mod direct_download;
pub mod download_host;
pub mod download_manager;
pub mod download_queue;
pub mod download_sources;
pub mod download_url;
pub mod duplicate_pages;
pub mod duplicates;
pub mod embed_worker_client;
pub mod font_pattern;
pub mod geoip;
pub mod gpu_worker_client;
pub mod handoff;
pub mod health;
pub mod heartbeat;
pub mod integrity_backfill;
pub mod integrity_scan;
pub mod job_worker;
pub mod jobs;
pub mod library_diagnostics;
pub mod llm_prompts;
pub mod llm_usage;
pub mod login;
pub mod logs;
pub mod memory_mode;
pub mod misc;
pub mod missing_volumes;
pub mod mojibake;
pub mod opds;
pub mod opensearch;
pub mod origin;
pub(crate) mod page_dimensions;
pub mod page_identity_jobs;
pub(crate) mod page_relocate;
pub mod patch_provenance;
pub mod plugin_wizard;
pub mod plugins;
pub mod preferences;
pub mod procedure;
pub mod quick_view;
pub mod read_stats;
pub mod recommend;
pub mod recommend_llm;
pub mod recommend_precompute;
pub mod recycle;
pub mod recycle_merge;
pub mod redownload_restore;
pub mod repair;
pub mod resources;
pub mod revision_carryover;
pub mod revision_check;
pub mod revision_diff;
pub mod revision_history;
pub mod safety_password;
pub mod scripts;
pub mod search;
pub mod search_history;
pub mod sessions;
pub mod settings;
pub mod snapshots;
pub mod source_lookup;
pub mod tank_members;
pub mod version_chains;
pub use lanrurugi_share::attempts as share_attempts;
pub mod ingest_clock;
pub mod share_host;
pub mod share_imports;
pub mod share_net;
pub mod share_recipient;
pub mod share_settings;
pub mod shares;
pub mod shinobu;
pub mod stamps;
pub mod state;
pub mod stats;
pub mod storage_warnings;
pub mod subscriptions;
pub mod successors;
pub mod tag_rules;
mod tag_tool;
pub mod tankoubon_grouping;
pub mod tankoubon_zip;
pub mod tankoubons;
pub mod terminology_glossary;
pub mod thumbnail_failures;
pub mod trace_context;
pub mod translation;
pub mod translation_pipeline;
pub mod translation_settings;
pub mod upload;
pub mod upload_folders;
pub mod version;
pub mod visibility;

pub use state::{AppState, AuthConfig, LibraryPaths, Repositories};

use axum::Router;

/// Root router for the `lanrurugi-api` crate — merges each endpoint-group's routes. Response
/// shapes/paths below are additive-only over the verified legacy `tools/openapi.yaml` contract
/// (constitution Principle II); see each submodule for the specific paths it covers.
///
/// Does **not** include [`login::router`] or [`settings::public_router`] — those must stay
/// reachable without a valid API key/session (see each module's docs), so the server wires them
/// in separately, unprotected.
pub fn router() -> Router<AppState> {
    Router::new()
        .merge(activity::router())
        .merge(recycle::router())
        .merge(safety_password::router())
        .merge(api_tokens::router())
        .merge(archive_split::router())
        .merge(archives::router())
        .merge(quick_view::router())
        .merge(origin::router())
        .merge(read_stats::router())
        .merge(integrity_backfill::router())
        .merge(page_identity_jobs::router())
        .merge(storage_warnings::router())
        .merge(integrity_scan::router())
        .merge(direct_download::router())
        .merge(bench::router())
        .merge(bookmarks::router())
        .merge(categories::router())
        .merge(tankoubons::router())
        .merge(shares::router())
        .merge(diagnostics::router())
        .merge(resources::api::router())
        .merge(share_recipient::router())
        .merge(share_imports::router())
        .merge(tankoubon_grouping::router())
        .merge(stamps::router())
        .merge(misc::router())
        .merge(shinobu::router())
        .merge(upload::router())
        .merge(upload_folders::router())
        .merge(search::router())
        .merge(source_lookup::router())
        .merge(revision_check::router())
        .merge(auto_update::router())
        .merge(revision_history::router())
        .merge(revision_diff::router())
        .merge(version_chains::router())
        .merge(missing_volumes::router())
        .merge(tag_rules::router())
        .merge(tag_tool::router())
        .merge(stats::router())
        .merge(opds::router())
        .merge(plugins::router())
        .merge(plugin_wizard::router())
        .merge(llm_usage::router())
        .merge(preferences::router())
        .merge(search_history::router())
        .merge(database::router())
        .merge(deletions::router())
        .merge(snapshots::router())
        .merge(download_queue::router())
        .merge(subscriptions::api::router())
        .merge(duplicate_pages::router())
        .merge(duplicates::router())
        .merge(jobs::router())
        .merge(settings::router())
        .merge(scripts::router())
        .merge(sessions::router())
        .merge(logs::router())
        .merge(recommend::router())
        // `specs/004-ocr-manga-translation` — all new, additive paths (Principle II).
        .merge(translation::router())
        .merge(translation_settings::router())
        .merge(terminology_glossary::router())
        .merge(font_pattern::router())
}
