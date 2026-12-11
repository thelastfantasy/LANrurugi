//! Chapter presets stored as codes: the quick-add menu's cover, back cover, colour pages, omake,
//! afterword and illustration used to be stored as their label in the interface language of the
//! moment ("封面", "Cover", "表紙"), so they did not follow a later language change and could not be
//! told apart from a typed title. They are codes now, like `toc` and `c<n>` always were; this
//! converts what a library already holds, once, after a full snapshot, before the server takes
//! requests. Archives and recycle-bin snapshots both; anything not exactly a preset label stays.
//! [`MARKER_KEY`] records completion, after which a start costs one `EXISTS`.

use std::sync::Arc;

use anyhow::Context;
use deadpool_redis::redis::AsyncCommands;
use lanrurugi_core::entities::TocEntry;
use lanrurugi_storage::recycle::RecycleRepository;
use lanrurugi_storage::redis::RedisDbs;
use lanrurugi_storage::repository::ArchiveRepository;

/// Config DB: set (to the completion time) once every stored label has been converted.
pub const MARKER_KEY: &str = "LANRURUGI_TOC_CODES_V1";

/// Each preset's labels in the languages that ever translated it (the others fell back to English),
/// and the code it is stored as now. A test checks them against the locale files.
const LABELS: [(&str, [&str; 3]); 7] = [
    ("toc", ["目录", "目次", "Table of Contents"]),
    ("cover", ["封面", "表紙", "Cover"]),
    ("backcover", ["封底", "裏表紙", "Back Cover"]),
    ("color", ["彩页", "カラーページ", "Color Pages"]),
    ("omake", ["番外／附赠", "おまけ", "Omake"]),
    ("afterword", ["作者留言", "あとがき", "Afterword"]),
    ("illust", ["插图", "イラスト", "Illustration"]),
];

/// The code a stored chapter name stands for, when it is exactly a preset label or a quick-added
/// chapter's label ("第 3 章", "Chapter 3"); `None` for anything else, which stays as typed.
pub(crate) fn code_for(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if let Some((code, _)) = LABELS
        .iter()
        .find(|(_, labels)| labels.iter().any(|l| l.eq_ignore_ascii_case(trimmed)))
    {
        return Some((*code).to_string());
    }
    let digits = trimmed
        .strip_prefix('第')
        .and_then(|rest| rest.strip_suffix('章'))
        .or_else(|| {
            trimmed
                .get(..8)
                .filter(|head| head.eq_ignore_ascii_case("chapter "))
                .map(|_| &trimmed[8..])
        })?
        .trim();
    let n: u32 = digits.parse().ok()?;
    (1..=9999).contains(&n).then(|| format!("c{n}"))
}

fn convert(toc: &mut [TocEntry]) -> usize {
    let mut changed = 0;
    for entry in toc {
        if let Some(code) = code_for(&entry.name).filter(|code| *code != entry.name) {
            entry.name = code;
            changed += 1;
        }
    }
    changed
}

/// Converts stored labels if it has not run yet; returns how many entries changed, `None` when it
/// had already completed earlier.
pub async fn run(
    redis: &RedisDbs,
    backup: &crate::pre_upgrade::PreUpgradeBackup<'_>,
) -> anyhow::Result<Option<usize>> {
    let mut config = redis.config.get().await?;
    let done: bool = config.exists(MARKER_KEY).await?;
    if done {
        return Ok(None);
    }
    drop(config);

    let archives = ArchiveRepository::new(redis.archive.clone());
    let recycle = RecycleRepository::new(redis.archive.clone());
    let pending: Vec<_> = archives
        .list_all()
        .await?
        .into_iter()
        .filter(|a| {
            a.toc
                .iter()
                .any(|t| code_for(&t.name).is_some_and(|c| c != t.name))
        })
        .map(|a| a.id)
        .collect();
    let recycled: Vec<_> = recycle
        .list()
        .await?
        .into_iter()
        .filter(|e| {
            e.snapshot
                .toc
                .iter()
                .any(|t| code_for(&t.name).is_some_and(|c| c != t.name))
        })
        .collect();

    let mut changed = 0;
    if !pending.is_empty() || !recycled.is_empty() {
        backup
            .ensure()
            .await
            .context("chapter codes: the pre-upgrade snapshot failed, so nothing was converted")?;
        let library = lanrurugi_library::Library::new(
            redis,
            Arc::new(lanrurugi_search::Equivalence::default()),
        );
        for id in &pending {
            // One unreadable record must not keep the server from starting: it keeps its labels
            // (shown as typed) and is named in the log; anything else (Redis gone) stops the start.
            match library
                .update_archive(id, |a| changed += convert(&mut a.toc))
                .await
            {
                Ok(_) => {}
                Err(e @ lanrurugi_storage::repository::RepositoryError::UnreadableTags(_)) => {
                    tracing::error!(archive = %id, error = %e, "chapter codes: archive skipped");
                }
                Err(e) => return Err(e.into()),
            }
        }
        for mut entry in recycled {
            changed += convert(&mut entry.snapshot.toc);
            recycle.put(&entry).await?;
        }
    }

    let mut config = redis.config.get().await?;
    let _: () = config
        .set(MARKER_KEY, jiff::Timestamp::now().to_string())
        .await?;
    tracing::info!(
        archives = pending.len(),
        entries = changed,
        "chapter codes: stored preset labels converted"
    );
    Ok(Some(changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_and_chapter_titles_become_codes() {
        assert_eq!(code_for("封面").as_deref(), Some("cover"));
        assert_eq!(code_for(" back cover ").as_deref(), Some("backcover"));
        assert_eq!(code_for("番外／附赠").as_deref(), Some("omake"));
        assert_eq!(code_for("第 12 章").as_deref(), Some("c12"));
        assert_eq!(code_for("Chapter 3").as_deref(), Some("c3"));
        assert_eq!(code_for("第 9 章 结构体"), None);
        assert_eq!(code_for("封面介绍"), None);
        assert_eq!(code_for("致谢"), None);
    }

    #[test]
    fn the_labels_match_the_locale_files() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/frontend/src/i18n/locales");
        let keys = [
            ("toc", "reader.tableOfContents"),
            ("cover", "reader.cover"),
            ("backcover", "reader.backCover"),
            ("color", "reader.colorPages"),
            ("omake", "reader.omake"),
            ("afterword", "reader.afterword"),
            ("illust", "reader.illustration"),
        ];
        for (locale, index) in [("zh", 0), ("ja", 1), ("en", 2)] {
            let raw = std::fs::read_to_string(dir.join(format!("{locale}.json"))).unwrap();
            let strings: serde_json::Value = serde_json::from_str(&raw).unwrap();
            for (code, key) in keys {
                let label = LABELS.iter().find(|(c, _)| *c == code).unwrap().1[index];
                assert_eq!(strings[key].as_str(), Some(label), "{key} in {locale}");
            }
        }
    }
}
