// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Gescannte PDF durchsuchbar machen: unsichtbare Textebene über das Original legen
//! (siehe [`extract::add_text_layer`]) und als neue Version speichern.

use std::collections::HashMap;
use std::sync::Mutex;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use shared::SearchableStatus;

use super::documents::{add_version, Upload};
use crate::db::DocRow;
use crate::error::{AppError, AppResult};
use crate::extract;
use crate::rights::Rights;
use crate::state::AppState;

/// Laufende (`None`) und gescheiterte Umwandlungen je Dokument
static JOBS: Mutex<Option<HashMap<i64, Option<String>>>> = Mutex::new(None);
/// Rechnet auf mehreren Kernen, darum eine nach der anderen
static TURN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

fn jobs<T>(f: impl FnOnce(&mut HashMap<i64, Option<String>>) -> T) -> T {
    f(JOBS.lock().unwrap().get_or_insert_default())
}

async fn available(st: &AppState, doc: &DocRow) -> bool {
    st.config.ocr_enabled
        && doc.extension.eq_ignore_ascii_case("pdf")
        && extract::needs_text_layer(&st.storage.file_path(&doc.sha256)).await.unwrap_or(false)
}

pub async fn status(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<Json<SearchableStatus>> {
    let doc = rights.doc(&st.pool, id).await?;
    rights.check_edit(&st.pool, &[id]).await?;
    let job = jobs(|j| j.get(&id).cloned());
    let running = job == Some(None);
    Ok(Json(SearchableStatus { available: running || available(&st, &doc).await, running, error: job.flatten() }))
}

pub async fn start(State(st): State<AppState>, rights: Rights, Path(id): Path<i64>) -> AppResult<StatusCode> {
    let doc = rights.doc(&st.pool, id).await?;
    rights.check_edit(&st.pool, &[id]).await?;
    if !st.config.ocr_enabled {
        return Err(AppError::bad_request("Die Texterkennung ist auf diesem Server ausgeschaltet"));
    }
    if !available(&st, &doc).await {
        return Err(AppError::bad_request("Das geht nur bei gescannten PDFs, die noch nicht durchsuchbar sind"));
    }
    if jobs(|j| j.get(&id) == Some(&None) || { j.insert(id, None); false }) {
        return Ok(StatusCode::ACCEPTED);
    }
    let job = async move {
        let task = crate::tasks::start("document", &doc.title, "Durchsuchbar machen", Some(id));
        let res = tokio::select! {
            _ = st.restart.cancelled() => Err(anyhow::anyhow!("Durch einen Neustart abgebrochen")),
            r = convert(&st, &doc, &task) => r,
        };
        drop(task);
        if let Err(e) = &res {
            tracing::warn!("Dokument {id} nicht durchsuchbar gemacht: {e:#}");
        }
        jobs(|j| match res {
            Ok(()) => j.remove(&id),
            Err(e) => j.insert(id, Some(format!("{e:#}"))),
        });
    };
    tokio::spawn(crate::history::act_as(crate::history::actor(), job));
    Ok(StatusCode::ACCEPTED)
}

async fn convert(st: &AppState, doc: &DocRow, task: &crate::tasks::Task) -> anyhow::Result<()> {
    let _turn = TURN.acquire().await?;
    let dir = Dir(st.storage.tmp_dir().join(format!("textebene-{:016x}", rand::random::<u64>())));
    tokio::fs::create_dir_all(&dir.0).await?;
    let path = st.storage.file_path(&doc.sha256);
    if signed(&path).await? {
        anyhow::bail!("Die PDF ist digital signiert, die Signatur ginge verloren");
    }
    let opts = extract::ExtractOptions::new(st);
    let file = extract::add_text_layer(&path, &opts, &dir.0, |done, all| {
        task.phase(format!("Durchsuchbar machen: {done} von {all} Seiten"))
    })
    .await?;
    let stream = tokio_util::io::ReaderStream::new(tokio::fs::File::open(&file).await?);
    let staged = st.storage.stage(stream, usize::MAX).await?;
    let now = crate::db::get_doc(&st.pool, doc.id).await?;
    let Some(now) = now.filter(|n| n.version == doc.version) else {
        st.storage.discard(&staged).await;
        anyhow::bail!("Das Dokument wurde inzwischen geändert");
    };
    let upload = Upload { staged, filename: now.original_filename.clone(), mime: now.mime.clone() };
    add_version(st, &now, upload, None).await.map_err(|e| anyhow::anyhow!("{e:?}"))?;
    Ok(())
}

/// Arbeitsordner, auch bei Abbruch wieder weg
struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Digital signiert? Jede Signatur nennt unverschlüsselt ihren `/ByteRange`.
async fn signed(path: &std::path::Path) -> anyhow::Result<bool> {
    let data = tokio::fs::read(path).await?;
    Ok(tokio::task::spawn_blocking(move || data.windows(10).any(|w| w == b"/ByteRange")).await?)
}

#[cfg(test)]
mod tests {
    use axum::http::StatusCode;
    use serde_json::json;

    use super::super::documents::{store_uploads, Upload, UploadForm};
    use crate::api::users::tests::{call, login, test_state_with_password};
    use crate::state::{cleanup_test_state, AppState};
    use crate::{db, extract};

    /// PDF aus Objekten ab Nummer 1 (die Querverweistabelle ergänzt poppler)
    fn pdf(objects: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"%PDF-1.4\n".to_vec();
        for (i, o) in objects.iter().enumerate() {
            out.extend(format!("{} 0 obj\n", i + 1).bytes());
            out.extend(o);
            out.extend(b"\nendobj\n");
        }
        out.extend(b"trailer\n<< /Root 1 0 R >>\n%%EOF\n");
        out
    }

    fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
        [format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes(), data, b"\nendstream"].concat()
    }

    /// Erste Seite mit Text, zweite nur ein Bild; `extra` ergänzt die zweite Seite
    fn document(image: Option<&[u8]>, extra: &str) -> Vec<u8> {
        let text = b"BT /F1 24 Tf 50 700 Td (Rechnung fuer Heuballen) Tj 0 -60 Td (Betrag Euro) Tj ET";
        let mut o = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            format!("<< /Type /Pages /Kids [4 0 R{}] /Count {} >>", if image.is_some() { " 6 0 R" } else { "" }, 1 + image.is_some() as u8).into_bytes(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Resources << /Font << /F1 3 0 R >> >> /Contents 5 0 R >>".to_vec(),
            stream("", text),
        ];
        if let Some(image) = image {
            let size = image::load_from_memory(image).unwrap();
            let dict = format!(
                "/Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode",
                size.width(),
                size.height()
            );
            o.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] {extra} /Resources << /XObject << /I 8 0 R >> >> /Contents 7 0 R >>").into_bytes());
            o.push(stream("", b"595 0 0 842 0 0 cm /I Do"));
            o.push(stream(&dict, image));
        }
        pdf(&o)
    }

    async fn add(st: &AppState, name: &str, data: Vec<u8>) -> i64 {
        let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(axum::body::Bytes::from(data))]);
        let staged = st.storage.stage(stream, usize::MAX).await.unwrap();
        let form = UploadForm { uploads: vec![Upload { staged, filename: name.into(), mime: "application/pdf".into() }], ..Default::default() };
        store_uploads(st, form).await.unwrap()[0].document.id
    }

    #[tokio::test]
    async fn adds_text_layer_as_new_version() {
        for tool in ["pdftoppm", "tesseract", "qpdf"] {
            if std::process::Command::new(tool).arg("--version").output().is_err() {
                eprintln!("{tool} fehlt, Test übersprungen");
                return;
            }
        }
        let (mut st, _rx) = test_state_with_password().await;
        let inner = std::sync::Arc::get_mut(&mut st.inner).unwrap();
        inner.config.ocr_enabled = true;
        inner.config.ocr_lang = "eng".into();
        let app = crate::api::router(st.clone());
        let main = login(&app, "", "haupt").await.unwrap();
        let src = st.storage.tmp_dir().join("vorlage.pdf");
        std::fs::write(&src, document(None, "")).unwrap();
        let image = extract::render_page(&src, 1, 2000).await.unwrap();

        let run = |id: i64| {
            let (app, main) = (app.clone(), main.clone());
            async move {
                let url = format!("/api/documents/{id}/searchable");
                assert_eq!(call(&app, "POST", &url, &main, json!(null)).await.0, StatusCode::ACCEPTED);
                loop {
                    let v = call(&app, "GET", &url, &main, json!(null)).await.1;
                    if v["running"] == false {
                        return v;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            }
        };

        // Nur die Seite ohne Text bekommt welchen, die gedrehte ebenso
        for (name, extra) in [("a.pdf", ""), ("b.pdf", "/Rotate 180")] {
            let turned = image::load_from_memory(&image).unwrap().rotate180();
            let mut bytes = std::io::Cursor::new(Vec::new());
            turned.write_to(&mut bytes, image::ImageFormat::Jpeg).unwrap();
            let id = add(&st, name, document(Some(if extra.is_empty() { &image } else { bytes.get_ref() }), extra)).await;
            let v = run(id).await;
            assert_eq!((&v["error"], &v["available"]), (&json!(null), &json!(false)), "{v}");
            let doc = db::get_doc(&st.pool, id).await.unwrap().unwrap();
            assert_eq!((doc.version, doc.original_filename.as_str()), (2, name));
            let opts = extract::ExtractOptions { ocr: false, ..extract::ExtractOptions::new(&st) };
            let text = extract::extract(&st.storage.file_path(&doc.sha256), "pdf", &opts).await.unwrap().text;
            let pages = extract::split_pages(&text, 2).unwrap();
            for p in pages {
                assert_eq!(p.matches("Heuballen").count(), 1, "{text}");
            }
            let url = format!("/api/documents/{id}/searchable");
            assert_eq!(call(&app, "POST", &url, &main, json!(null)).await.0, StatusCode::BAD_REQUEST);
        }

        // Signiert oder danach verschoben: Es bleibt bei der ersten Version
        for (name, extra, reason) in [("c.pdf", "/X << /ByteRange [0 1 2 3] >>", "signiert"), ("d.pdf", "/CropBox [40 300 500 800]", "anders aus")] {
            let id = add(&st, name, document(Some(&image), extra)).await;
            let v = run(id).await;
            assert!(v["error"].as_str().unwrap_or_default().contains(reason), "{v}");
            assert_eq!(db::get_doc(&st.pool, id).await.unwrap().unwrap().version, 1);
        }
        assert!(!std::fs::read_dir(st.storage.tmp_dir()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("textebene-")));
        cleanup_test_state(&st);
    }
}
