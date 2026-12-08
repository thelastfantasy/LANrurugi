//! `POST /stats/export`: the statistics modal's figures as files — an XLSX with one sheet per table,
//! or CSV: one file of sections, or — when archives and tankoubons are mixed, whose columns differ —
//! a zip with one file per table. One archive, one tankoubon (adds its volumes) and a batch (adds
//! totals and one row per item) get different tables. Column, sheet and chapter names come from the
//! viewer's language through `labels`.

use std::collections::HashMap;

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use rust_xlsxwriter::{ExcelDateTime, Format, Workbook, Worksheet, XlsxError};
use serde::Deserialize;
use serde_json::Value;

use super::{batch_totals, page_rows, resolve_window, Identities, Subject};
use crate::common::error;
use crate::AppState;
use lanrurugi_storage::read_stats::Totals;

#[derive(Deserialize)]
pub(super) struct ExportBody {
    ids: Vec<String>,
    #[serde(default)]
    window: Option<String>,
    format: String,
    #[serde(default)]
    labels: HashMap<String, String>,
}

/// One cell, typed so the XLSX can format it; the CSV writes each as text.
#[derive(Clone)]
enum Cell {
    Text(String),
    Int(u64),
    /// Seconds, written with one decimal.
    Secs(f64),
    Bytes(u64),
    /// 0–1.
    Share(f64),
    /// Unix seconds, shown in the configured timezone.
    Time(u64),
    Empty,
}

impl Cell {
    fn opt_int(v: Option<u64>) -> Self {
        v.map_or(Cell::Empty, Cell::Int)
    }
    fn opt_time(v: Option<u64>) -> Self {
        v.filter(|t| *t > 0).map_or(Cell::Empty, Cell::Time)
    }
    fn text(v: impl Into<String>) -> Self {
        Cell::Text(v.into())
    }
}

/// One table: its sheet name and header, then its rows.
struct Table {
    sheet: String,
    header: Vec<String>,
    rows: Vec<Vec<Cell>>,
    /// Written even with no rows (the summary); other empty tables are left out.
    keep: bool,
}

/// The export's words: a label from the request, or the English fallback.
struct Words<'a>(&'a HashMap<String, String>);

impl Words<'_> {
    fn get(&self, key: &str, fallback: &str) -> String {
        self.0
            .get(key)
            .cloned()
            .unwrap_or_else(|| fallback.to_string())
    }

    /// A stored chapter name as the viewer reads it: preset codes through `toc:<code>`, numbered
    /// ones through `tocn:<prefix>` (with `{n}`), anything else as typed.
    fn chapter(&self, name: &str) -> String {
        let lower = name.trim().to_ascii_lowercase();
        if let Some(label) = self.0.get(&format!("toc:{lower}")) {
            return label.clone();
        }
        let mut numbered: Vec<(&str, &String)> = self
            .0
            .iter()
            .filter_map(|(k, v)| k.strip_prefix("tocn:").map(|p| (p, v)))
            .collect();
        numbered.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
        for (prefix, template) in numbered {
            if let Some(n) = lower.strip_prefix(prefix)
                && !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit())
            {
                return template.replace("{n}", n);
            }
        }
        name.to_string()
    }
}

fn u(v: &Value, field: &str) -> Option<u64> {
    v[field].as_u64()
}

fn average_image_size(info: &Value) -> Option<u64> {
    let bytes = u(info, "image_bytes")?;
    let count = u(info, "image_entries").filter(|n| *n > 0)?;
    Some(bytes / count)
}

fn type_name(mime: &str, w: &Words) -> String {
    if mime == "other" {
        w.get("type_other", "other")
    } else {
        mime.trim_start_matches("image/").to_ascii_uppercase()
    }
}

/// `JPEG 80% · PNG 20%`.
fn type_mix(info: &Value, w: &Words) -> String {
    let types = info["image_types"].as_array().cloned().unwrap_or_default();
    let total: u64 = types.iter().filter_map(|t| u(t, "count")).sum();
    if total == 0 {
        return String::new();
    }
    types
        .iter()
        .map(|t| {
            let count = u(t, "count").unwrap_or(0);
            format!(
                "{} {:.0}%",
                type_name(t["mime"].as_str().unwrap_or(""), w),
                count as f64 * 100.0 / total as f64
            )
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn size_text(info: &Value, avg: bool) -> Cell {
    let d = &info["dimensions"];
    let (wk, hk) = if avg {
        ("avg_width", "avg_height")
    } else {
        ("common_width", "common_height")
    };
    match (u(d, wk), u(d, hk)) {
        (Some(w), Some(h)) if w > 0 => Cell::text(format!("{w} × {h}")),
        _ => Cell::Empty,
    }
}

/// Of the file-fact columns, those a tankoubon has one value for (summed or earliest / latest):
/// all but format, published and file created.
const TANK_INFO: &[usize] = &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 14, 15, 16];

/// The file-fact columns shared by the summary and volume sheets.
fn info_header(w: &Words) -> Vec<String> {
    [
        ("col_format", "format"),
        ("col_file_size", "file size (bytes)"),
        ("col_entries", "files inside"),
        ("col_image_entries", "images"),
        ("col_other_entries", "other files"),
        ("col_folders", "folders"),
        ("col_image_bytes", "images total (bytes)"),
        ("col_average_image_size", "average image (bytes)"),
        ("col_image_types", "image types"),
        ("col_average_dimensions", "average size (px)"),
        ("col_common_dimensions", "most common size (px)"),
        ("col_date_added", "added"),
        ("col_published", "published"),
        ("col_file_created", "file created"),
        ("col_file_modified", "file modified"),
        ("col_replaced_at", "replaced by newer"),
        ("col_last_read", "last read"),
    ]
    .iter()
    .map(|(k, f)| w.get(k, f))
    .collect()
}

fn info_cells(info: &Value, w: &Words) -> Vec<Cell> {
    vec![
        info["format"]
            .as_str()
            .map_or(Cell::Empty, |f| Cell::text(f.to_ascii_uppercase())),
        u(info, "file_size").map_or(Cell::Empty, Cell::Bytes),
        Cell::opt_int(u(info, "entries")),
        Cell::opt_int(u(info, "image_entries")),
        Cell::opt_int(u(info, "other_entries")),
        Cell::opt_int(u(info, "folders")),
        u(info, "image_bytes").map_or(Cell::Empty, Cell::Bytes),
        average_image_size(info).map_or(Cell::Empty, Cell::Bytes),
        Cell::text(type_mix(info, w)),
        size_text(info, true),
        size_text(info, false),
        Cell::opt_time(u(info, "date_added")),
        Cell::opt_time(u(info, "published")),
        Cell::opt_time(u(info, "file_created")),
        Cell::opt_time(u(info, "file_modified")),
        Cell::opt_time(u(info, "replaced_at")),
        Cell::opt_time(u(info, "last_read")),
    ]
}

/// An archive's origin as columns: how, when, and what it names.
fn origin_cells(origin: Option<&lanrurugi_core::origin::ArchiveOrigin>, w: &Words) -> Vec<Cell> {
    let Some(o) = origin else {
        return vec![
            Cell::text(w.get("origin_unrecorded", "not recorded")),
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
            Cell::Empty,
        ];
    };
    let kind = serde_json::to_value(o.kind)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    let text = |v: &Option<String>| v.clone().map_or(Cell::Empty, Cell::Text);
    vec![
        Cell::text(w.get(&format!("origin_{kind}"), &kind)),
        Cell::opt_time(Some(o.at)),
        text(&o.url),
        text(&o.plugin),
        text(&o.subscription_name),
        text(&o.filename),
        text(&o.split_from),
    ]
}

fn origin_header(w: &Words) -> Vec<String> {
    [
        ("col_origin", "origin"),
        ("col_origin_at", "added (origin)"),
        ("col_origin_url", "source URL"),
        ("col_origin_plugin", "plugin"),
        ("col_origin_subscription", "subscription"),
        ("col_origin_filename", "uploaded file name"),
        ("col_origin_split_from", "split from"),
    ]
    .iter()
    .map(|(k, f)| w.get(k, f))
    .collect()
}

/// A tankoubon's origins as one cell: `split 11 · upload 3`.
fn origin_mix(members: &[lanrurugi_core::entities::Archive], w: &Words) -> String {
    let mut counts: Vec<(String, u64)> = Vec::new();
    for m in members {
        let kind = match &m.origin {
            Some(o) => serde_json::to_value(o.kind)
                .ok()
                .and_then(|v| v.as_str().map(|k| w.get(&format!("origin_{k}"), k)))
                .unwrap_or_default(),
            None => w.get("origin_unrecorded", "not recorded"),
        };
        match counts.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((kind, 1)),
        }
    }
    counts
        .into_iter()
        .map(|(k, n)| format!("{k} {n}"))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn kind_sum(totals: &Totals, prefix: u8) -> u64 {
    totals
        .opens
        .iter()
        .filter(|(actor, _)| actor.as_bytes().first() == Some(&prefix))
        .map(|(_, n)| n)
        .sum()
}

/// The chapter a page falls in, by the subject's chapter list (sorted by page).
fn chapter_at(toc: &[Value], page: u64) -> Option<&str> {
    toc.iter()
        .take_while(|e| u(e, "page").is_some_and(|p| p <= page))
        .last()
        .and_then(|e| e["name"].as_str())
}

type Row = (Subject, Totals, Value, Vec<Value>);

/// Every table of an export. One item gets its facts as a two-column overview and detail tables
/// without the repeated id and title; several get one row each, the id and title on every detail
/// row, and a totals table on top.
async fn tables(state: &AppState, rows: &[Row], w: &Words<'_>, meta: Vec<Vec<Cell>>) -> Vec<Table> {
    let single = rows.len() == 1;
    let id_title = || {
        if single {
            Vec::new()
        } else {
            vec![w.get("col_id", "id"), w.get("col_title", "title")]
        }
    };

    // Archives and tankoubons get their own columns: a tankoubon has no one format, publication or
    // creation time, and its origin is its volumes' origins counted.
    let reading_header = |extra: &[(&str, &str)]| {
        let mut h = vec![w.get("col_id", "id"), w.get("col_title", "title")];
        h.extend(extra.iter().map(|(k, f)| w.get(k, f)));
        h.extend(
            [
                ("col_views", "views"),
                ("col_views_session", "views (admin)"),
                ("col_views_token", "views (tokens)"),
                ("col_views_guest", "views (guests)"),
                ("col_readers", "readers"),
                ("col_dwell", "time spent (s)"),
                ("col_pages", "pages"),
                ("col_chapters", "chapters"),
            ]
            .iter()
            .map(|(k, f)| w.get(k, f)),
        );
        h
    };
    let mut archive_header = reading_header(&[]);
    archive_header.extend(info_header(w));
    archive_header.extend(origin_header(w));
    let mut tank_header = reading_header(&[("col_volumes", "volumes")]);
    tank_header.extend(
        TANK_INFO
            .iter()
            .map(|i| info_header(w)[*i].clone())
            .chain([w.get("col_origin", "origin")]),
    );

    let mut archive_rows = Vec::new();
    let mut tank_rows = Vec::new();
    let mut volumes = Vec::new();
    let mut readers = Vec::new();
    let mut pages = Vec::new();
    let mut chapters = Vec::new();
    let mut types = Vec::new();
    let mut identities = Identities::new(state);

    for (s, totals, info, members) in rows {
        let head = || {
            if single {
                Vec::new()
            } else {
                vec![Cell::text(&s.id), Cell::text(&s.title)]
            }
        };
        let toc = s.toc();
        let who = identities.list(totals).await;

        let is_tank = s.kind == "tankoubon";
        let mut row = vec![Cell::text(&s.id), Cell::text(&s.title)];
        if is_tank {
            row.push(Cell::Int(s.members.len() as u64));
        }
        row.extend([
            Cell::Int(totals.views()),
            Cell::Int(kind_sum(totals, b's')),
            Cell::Int(kind_sum(totals, b't')),
            Cell::Int(kind_sum(totals, b'g')),
            Cell::Int(who.len() as u64),
            Cell::Secs(totals.dwell_ms() as f64 / 1000.0),
            Cell::Int(u64::from(s.pagecount())),
            Cell::Int(s.chapters() as u64),
        ]);
        let facts = info_cells(info, w);
        if is_tank {
            row.extend(TANK_INFO.iter().map(|i| facts[*i].clone()));
            row.push(Cell::text(origin_mix(&s.members, w)));
            tank_rows.push(row);
        } else {
            row.extend(facts);
            row.extend(origin_cells(s.members[0].origin.as_ref(), w));
            archive_rows.push(row);
        }

        if s.kind == "tankoubon" {
            let mut offset = 0u64;
            for (i, (m, minfo)) in s.members.iter().zip(members).enumerate() {
                let mut r = head();
                r.extend([
                    Cell::Int(i as u64 + 1),
                    Cell::text(m.id.as_str()),
                    Cell::text(&m.title),
                    Cell::Int(offset + 1),
                    Cell::Int(offset + u64::from(m.pagecount)),
                    Cell::Int(m.toc.len() as u64),
                ]);
                r.extend(info_cells(minfo, w));
                r.extend(origin_cells(m.origin.as_ref(), w));
                volumes.push(r);
                offset += u64::from(m.pagecount);
            }
        }

        let total_views = totals.views().max(1) as f64;
        for i in &who {
            let mut r = head();
            r.extend([
                Cell::text(w.get(
                    &format!("kind_{}", i["kind"].as_str().unwrap_or("")),
                    i["kind"].as_str().unwrap_or(""),
                )),
                i["label"].as_str().map_or(Cell::Empty, Cell::text),
                Cell::text(w.get(
                    &format!("status_{}", i["status"].as_str().unwrap_or("")),
                    i["status"].as_str().unwrap_or(""),
                )),
                Cell::Int(u(i, "views").unwrap_or(0)),
                Cell::Share(u(i, "views").unwrap_or(0) as f64 / total_views),
                Cell::Secs(u(i, "dwell_ms").unwrap_or(0) as f64 / 1000.0),
            ]);
            readers.push(r);
        }

        for p in page_rows(totals) {
            let page = u(&p, "page").unwrap_or(0);
            let views = u(&p, "views").unwrap_or(0);
            let dwell = u(&p, "dwell_ms").unwrap_or(0) as f64 / 1000.0;
            let mut r = head();
            r.extend([
                Cell::Int(page),
                chapter_at(&toc, page).map_or(Cell::Empty, |c| Cell::text(w.chapter(c))),
                Cell::Int(views),
                Cell::Secs(dwell),
                if views > 0 {
                    Cell::Secs(dwell / views as f64)
                } else {
                    Cell::Empty
                },
            ]);
            pages.push(r);
        }

        for e in &toc {
            let mut r = head();
            r.extend([
                Cell::opt_int(u(e, "page")),
                Cell::text(w.chapter(e["name"].as_str().unwrap_or(""))),
            ]);
            chapters.push(r);
        }

        let mix = info["image_types"].as_array().cloned().unwrap_or_default();
        let total: u64 = mix.iter().filter_map(|t| u(t, "count")).sum();
        for t in &mix {
            let count = u(t, "count").unwrap_or(0);
            let bytes = u(t, "bytes");
            let mut r = head();
            r.extend([
                Cell::text(type_name(t["mime"].as_str().unwrap_or(""), w)),
                Cell::Int(count),
                Cell::Share(if total == 0 {
                    0.0
                } else {
                    count as f64 / total as f64
                }),
                bytes.map_or(Cell::Empty, Cell::Bytes),
                bytes
                    .filter(|_| count > 0)
                    .map_or(Cell::Empty, |b| Cell::Bytes(b / count)),
            ]);
            types.push(r);
        }
    }

    let with = |extra: &[(&str, &str)]| {
        let mut h = id_title();
        h.extend(extra.iter().map(|(k, f)| w.get(k, f)));
        h
    };
    let mut volume_header = with(&[
        ("col_volume_no", "#"),
        ("col_volume_id", "volume id"),
        ("col_volume_title", "volume"),
        ("col_page_from", "from page"),
        ("col_page_to", "to page"),
        ("col_chapters", "chapters"),
    ]);
    volume_header.extend(info_header(w));
    volume_header.extend(origin_header(w));

    let table =
        |sheet: (&str, &str), header: Vec<String>, rows: Vec<Vec<Cell>>, keep: bool| Table {
            sheet: w.get(sheet.0, sheet.1),
            header,
            rows,
            keep,
        };
    let two_columns = || vec![w.get("col_item", "item"), w.get("col_value", "value")];
    let mut out = vec![table(("sheet_about", "About"), two_columns(), meta, true)];
    if single {
        // One item reads better down the page than across one very wide row.
        let (header, row) = if tank_rows.is_empty() {
            (archive_header, archive_rows.pop())
        } else {
            (tank_header, tank_rows.pop())
        };
        let overview = header
            .into_iter()
            .zip(row.unwrap_or_default())
            .filter(|(_, cell)| !matches!(cell, Cell::Empty))
            .map(|(label, cell)| vec![Cell::Text(label), cell])
            .collect();
        out.push(table(
            ("sheet_overview", "Overview"),
            two_columns(),
            overview,
            true,
        ));
    } else {
        out.push(table(
            ("sheet_totals", "Totals"),
            two_columns(),
            totals_rows(rows, w),
            true,
        ));
        out.push(table(
            ("sheet_archives", "Archives"),
            archive_header,
            archive_rows,
            false,
        ));
        out.push(table(
            ("sheet_tankoubons", "Tankoubons"),
            tank_header,
            tank_rows,
            false,
        ));
    }
    out.push(table(
        ("sheet_volumes", "Volumes"),
        volume_header,
        volumes,
        false,
    ));
    out.push(table(
        ("sheet_readers", "Readers"),
        with(&[
            ("col_reader_kind", "reader kind"),
            ("col_reader", "reader"),
            ("col_reader_status", "status"),
            ("col_views", "views"),
            ("col_view_share", "share of views"),
            ("col_dwell", "time spent (s)"),
        ]),
        readers,
        false,
    ));
    out.push(table(
        ("sheet_pages", "Pages"),
        with(&[
            ("col_page", "page"),
            ("col_chapter", "chapter"),
            ("col_views", "views"),
            ("col_dwell", "time spent (s)"),
            ("col_dwell_per_view", "time per view (s)"),
        ]),
        pages,
        false,
    ));
    out.push(table(
        ("sheet_chapters", "Chapters"),
        with(&[("col_page", "page"), ("col_chapter", "chapter")]),
        chapters,
        false,
    ));
    out.push(table(
        ("sheet_image_types", "Image types"),
        with(&[
            ("col_image_type", "type"),
            ("col_count", "count"),
            ("col_share", "share"),
            ("col_total_size", "total (bytes)"),
            ("col_average_size", "average (bytes)"),
        ]),
        types,
        false,
    ));
    out
}

/// A batch's totals as label/value rows: how many of each, reading by reader kind, and the files.
fn totals_rows(rows: &[Row], w: &Words) -> Vec<Vec<Cell>> {
    let mut all = Totals::default();
    for (_, totals, _, _) in rows {
        all.merge(totals);
    }
    let tanks = rows.iter().filter(|(s, ..)| s.kind == "tankoubon").count() as u64;
    let sum = |f: &dyn Fn(&Row) -> u64| rows.iter().map(f).sum::<u64>();
    let info_sum = |field: &str| {
        rows.iter()
            .filter_map(|(_, _, i, _)| u(i, field))
            .sum::<u64>()
    };
    let images = info_sum("image_entries");
    let image_bytes = info_sum("image_bytes");
    let mut mix: Vec<(String, u64)> = Vec::new();
    for (_, _, info, _) in rows {
        for t in info["image_types"].as_array().into_iter().flatten() {
            let name = type_name(t["mime"].as_str().unwrap_or(""), w);
            let count = u(t, "count").unwrap_or(0);
            match mix.iter_mut().find(|(n, _)| *n == name) {
                Some((_, c)) => *c += count,
                None => mix.push((name, count)),
            }
        }
    }
    mix.sort_by_key(|m| std::cmp::Reverse(m.1));
    let mix_total: u64 = mix.iter().map(|(_, c)| c).sum();
    let mix_text = mix
        .iter()
        .map(|(n, c)| format!("{n} {:.0}%", *c as f64 * 100.0 / mix_total.max(1) as f64))
        .collect::<Vec<_>>()
        .join(" · ");
    let line = |key: &str, fallback: &str, cell: Cell| vec![Cell::text(w.get(key, fallback)), cell];
    vec![
        line("col_items", "items", Cell::Int(rows.len() as u64)),
        line(
            "col_archives",
            "archives",
            Cell::Int(rows.len() as u64 - tanks),
        ),
        line("col_tankoubons", "tankoubons", Cell::Int(tanks)),
        line("col_views", "views", Cell::Int(all.views())),
        line(
            "col_views_session",
            "views (admin)",
            Cell::Int(kind_sum(&all, b's')),
        ),
        line(
            "col_views_token",
            "views (tokens)",
            Cell::Int(kind_sum(&all, b't')),
        ),
        line(
            "col_views_guest",
            "views (guests)",
            Cell::Int(kind_sum(&all, b'g')),
        ),
        line(
            "col_dwell",
            "time spent (s)",
            Cell::Secs(all.dwell_ms() as f64 / 1000.0),
        ),
        line(
            "col_file_size",
            "file size (bytes)",
            Cell::Bytes(info_sum("file_size")),
        ),
        line(
            "col_pages",
            "pages",
            Cell::Int(sum(&|(s, ..)| u64::from(s.pagecount()))),
        ),
        line(
            "col_chapters",
            "chapters",
            Cell::Int(sum(&|(s, ..)| s.chapters() as u64)),
        ),
        line(
            "col_entries",
            "files inside",
            Cell::Int(info_sum("entries")),
        ),
        line("col_image_entries", "images", Cell::Int(images)),
        line(
            "col_image_bytes",
            "images total (bytes)",
            Cell::Bytes(image_bytes),
        ),
        line(
            "col_average_image_size",
            "average image (bytes)",
            image_bytes
                .checked_div(images)
                .map_or(Cell::Empty, Cell::Bytes),
        ),
        line("col_image_types", "image types", Cell::text(mix_text)),
    ]
}

fn csv_field(value: &str) -> String {
    if value.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

fn time_text(secs: u64, tz: &jiff::tz::TimeZone) -> String {
    jiff::Timestamp::from_second(secs as i64)
        .map(|t| {
            t.to_zoned_datetime(tz.clone())
                .strftime("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn cell_text(cell: &Cell, tz: &jiff::tz::TimeZone) -> String {
    match cell {
        Cell::Text(s) => s.clone(),
        Cell::Int(n) | Cell::Bytes(n) => n.to_string(),
        Cell::Secs(s) => format!("{s:.1}"),
        Cell::Share(f) => format!("{:.1}%", f * 100.0),
        Cell::Time(t) => time_text(*t, tz),
        Cell::Empty => String::new(),
    }
}

/// One table as CSV, with a byte-order mark so a spreadsheet reads it as UTF-8.
fn to_csv(table: &Table, tz: &jiff::tz::TimeZone) -> String {
    let mut out = String::from('\u{feff}');
    let line = |cells: Vec<String>| cells.join(",") + "\r\n";
    out.push_str(&line(table.header.iter().map(|h| csv_field(h)).collect()));
    for row in &table.rows {
        out.push_str(&line(
            row.iter().map(|c| csv_field(&cell_text(c, tz))).collect(),
        ));
    }
    out
}

/// A sheet name Excel accepts: no `[]:*?/\`, at most 31 characters.
fn sheet_name(name: &str) -> String {
    name.chars()
        .filter(|c| !"[]:*?/\\".contains(*c))
        .take(31)
        .collect()
}

fn excel_time(secs: u64, tz: &jiff::tz::TimeZone) -> Option<ExcelDateTime> {
    let t = jiff::Timestamp::from_second(secs as i64)
        .ok()?
        .to_zoned_datetime(tz.clone());
    ExcelDateTime::from_ymd(t.year() as u16, t.month() as u8, t.day() as u8)
        .ok()?
        .and_hms(t.hour() as u16, t.minute() as u8, f64::from(t.second()))
        .ok()
}

fn write_sheet(
    sheet: &mut Worksheet,
    table: &Table,
    tz: &jiff::tz::TimeZone,
) -> Result<(), XlsxError> {
    let bold = Format::new().set_bold();
    let int = Format::new().set_num_format("#,##0");
    let secs = Format::new().set_num_format("#,##0.0");
    let share = Format::new().set_num_format("0.0%");
    let time = Format::new().set_num_format("yyyy-mm-dd hh:mm:ss");
    sheet.set_name(sheet_name(&table.sheet))?;
    for (c, h) in table.header.iter().enumerate() {
        sheet.write_string_with_format(0, c as u16, h, &bold)?;
    }
    for (r, row) in table.rows.iter().enumerate() {
        let r = r as u32 + 1;
        for (c, cell) in row.iter().enumerate() {
            let c = c as u16;
            match cell {
                Cell::Text(s) => {
                    sheet.write_string(r, c, s)?;
                }
                Cell::Int(n) | Cell::Bytes(n) => {
                    sheet.write_number_with_format(r, c, *n as f64, &int)?;
                }
                Cell::Secs(s) => {
                    sheet.write_number_with_format(r, c, *s, &secs)?;
                }
                Cell::Share(f) => {
                    sheet.write_number_with_format(r, c, *f, &share)?;
                }
                Cell::Time(t) => match excel_time(*t, tz) {
                    Some(dt) => {
                        sheet.write_datetime_with_format(r, c, &dt, &time)?;
                    }
                    None => {
                        sheet.write_string(r, c, time_text(*t, tz))?;
                    }
                },
                Cell::Empty => {}
            }
        }
    }
    sheet.set_freeze_panes(1, 0)?;
    if !table.rows.is_empty() && !table.header.is_empty() {
        sheet.autofilter(0, 0, table.rows.len() as u32, table.header.len() as u16 - 1)?;
    }
    sheet.autofit();
    Ok(())
}

fn written(tables: &[Table]) -> impl Iterator<Item = &Table> {
    tables.iter().filter(|t| t.keep || !t.rows.is_empty())
}

fn to_xlsx(tables: &[Table], tz: &jiff::tz::TimeZone) -> Result<Vec<u8>, XlsxError> {
    let mut workbook = Workbook::new();
    for table in written(tables) {
        write_sheet(workbook.add_worksheet(), table, tz)?;
    }
    workbook.save_to_buffer()
}

/// Every table in one CSV, each under its name and separated by a blank line.
fn to_csv_sections(tables: &[Table], tz: &jiff::tz::TimeZone) -> String {
    let mut out = String::from('\u{feff}');
    for table in written(tables) {
        out.push_str(&csv_field(&table.sheet));
        out.push_str("\r\n");
        out.push_str(to_csv(table, tz).trim_start_matches('\u{feff}'));
        out.push_str("\r\n");
    }
    out
}

/// Every table as its own CSV, numbered in sheet order, in one zip.
fn to_csv_zip(tables: &[Table], tz: &jiff::tz::TimeZone) -> std::io::Result<Vec<u8>> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (i, table) in written(tables).enumerate() {
        zip.start_file(
            format!("{:02}-{}.csv", i + 1, sheet_name(&table.sheet)),
            options,
        )
        .map_err(std::io::Error::other)?;
        zip.write_all(to_csv(table, tz).as_bytes())?;
    }
    Ok(zip.finish().map_err(std::io::Error::other)?.into_inner())
}

/// `POST /stats/export` — an XLSX, or the same tables as one sectioned CSV or a zip of CSVs.
pub(super) async fn export(
    State(state): State<AppState>,
    axum::Json(body): axum::Json<ExportBody>,
) -> Response {
    let (window_name, window) = resolve_window(&state, body.window.as_deref()).await;
    let rows = match batch_totals(&state, &body.ids, &window).await {
        Ok(rows) => rows,
        Err(e) => return error(StatusCode::INTERNAL_SERVER_ERROR, "export_stats", e),
    };
    let tz = crate::settings::read_timezone(&state).await;
    let w = Words(&body.labels);
    let now = lanrurugi_core::clock::now_secs() as u64;
    let meta = vec![
        vec![
            Cell::text(w.get("about_window", "period")),
            Cell::text(w.get(&format!("window_{window_name}"), &window_name)),
        ],
        vec![
            Cell::text(w.get("about_exported", "exported")),
            Cell::Time(now),
        ],
        vec![
            Cell::text(w.get("about_timezone", "timezone")),
            Cell::text(tz.iana_name().unwrap_or("UTC")),
        ],
        vec![
            Cell::text(w.get("about_items", "items")),
            Cell::Int(rows.len() as u64),
        ],
    ];
    // Archives and tankoubons together make two different summary tables: only then is the CSV
    // split into one file per table.
    let mixed = rows.iter().any(|(s, ..)| s.kind == "tankoubon")
        && rows.iter().any(|(s, ..)| s.kind == "archive");
    let tables = tables(&state, &rows, &w, meta).await;
    let stamp = jiff::Timestamp::now().strftime("%Y%m%d-%H%M%S");
    let (bytes, mime, ext) = match body.format.as_str() {
        "csv" if mixed => match to_csv_zip(&tables, &tz) {
            Ok(bytes) => (bytes, "application/zip", "zip"),
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "export_stats",
                    e.to_string(),
                )
            }
        },
        "csv" => (
            to_csv_sections(&tables, &tz).into_bytes(),
            "text/csv; charset=utf-8",
            "csv",
        ),
        "xlsx" => match to_xlsx(&tables, &tz) {
            Ok(bytes) => (
                bytes,
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
                "xlsx",
            ),
            Err(e) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "export_stats",
                    e.to_string(),
                )
            }
        },
        other => {
            return error(
                StatusCode::BAD_REQUEST,
                "export_stats",
                format!("unknown format {other:?}"),
            )
        }
    };
    let filename = format!("stats-{window_name}-{stamp}.{ext}");
    (
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{filename}\""),
            ),
        ],
        bytes,
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_quotes_and_starts_with_a_bom() {
        let table = Table {
            sheet: "s".into(),
            header: vec!["id".into(), "title".into()],
            rows: vec![
                vec![Cell::text("a"), Cell::text("Vol, \"1\"")],
                vec![Cell::Share(0.5), Cell::Empty],
            ],
            keep: true,
        };
        let csv = to_csv(&table, &jiff::tz::TimeZone::UTC);
        assert!(csv.starts_with('\u{feff}'));
        assert!(csv.contains("a,\"Vol, \"\"1\"\"\"\r\n"));
        assert!(csv.ends_with("50.0%,\r\n"));
    }

    #[test]
    fn chapter_codes_read_in_the_viewer_s_language() {
        let labels: HashMap<String, String> = [
            ("toc:cover", "封面"),
            ("tocn:c", "第{n}章"),
            ("tocn:omake", "おまけ{n}"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        let w = Words(&labels);
        assert_eq!(w.chapter("cover"), "封面");
        assert_eq!(w.chapter("c12"), "第12章");
        assert_eq!(w.chapter("omake2"), "おまけ2");
        assert_eq!(w.chapter("My own title"), "My own title");
    }

    #[test]
    fn a_page_belongs_to_the_last_chapter_starting_at_or_before_it() {
        let toc = vec![
            serde_json::json!({"page": 1, "name": "cover"}),
            serde_json::json!({"page": 5, "name": "c1"}),
        ];
        assert_eq!(chapter_at(&toc, 4), Some("cover"));
        assert_eq!(chapter_at(&toc, 9), Some("c1"));
    }
}
