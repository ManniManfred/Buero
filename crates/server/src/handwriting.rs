// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Manfred Roßkamp

//! Handschrift lesen, ganz auf dem eigenen Server: Ein Modell findet die Textstücke, das zweite
//! liest jedes davon (Herkunft und Lizenzen: `models/README.md`). Beide werden erst bei Bedarf
//! geladen und danach wieder freigegeben.

use anyhow::{anyhow, Result};
use image::{imageops, GrayImage, RgbImage};
use rten::Model;
use rten_tensor::prelude::*;
use rten_tensor::NdTensor;

static FIND: &[u8] = include_bytes!("../models/zeilen.onnx");
static READ: &[u8] = include_bytes!("../models/handschrift.onnx");
/// Zeichen des Lesemodells ab Nummer 1; 0 heißt „nichts“ (aus seiner `config.json`)
const ALPHABET: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZäöüÄÖÜß0123456789 .,;:!?\"'()[]{}<>-–—_/\\@#%&*+=|€§°²³→←↑↓×÷";
/// Längste Seite des Bilds für die Zeilensuche
const FIND_SIDE: f32 = 960.0;
const READ_HEIGHT: u32 = 64;
const READ_WIDTH: u32 = 1024;
/// So viele Textstücke hat kein Zettel: Ein Muster statt Schrift rechnete sonst minutenlang
const MAX_PIECES: usize = 600;

/// Textstück als gedrehtes Rechteck: Mitte, Länge entlang der Zeile, Höhe, Winkel
#[derive(Clone, Copy, Debug, PartialEq)]
struct Piece {
    x: f32,
    y: f32,
    len: f32,
    height: f32,
    angle: f32,
}

/// Zeilen von oben nach unten; rechnet einige Sekunden auf allen Kernen
pub fn read(image: &[u8]) -> Result<Vec<String>> {
    // Unkomprimiert kann auch ein kleines JPEG riesig sein
    let mut r = image::ImageReader::new(std::io::Cursor::new(image)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    (limits.max_image_width, limits.max_image_height) = (Some(8000), Some(8000));
    r.limits(limits);
    let img = r.decode().map_err(|_| anyhow!("Das Bild lässt sich nicht lesen"))?.to_rgb8();
    let pieces = find(&img)?;
    if pieces.len() > MAX_PIECES {
        return Err(anyhow!("Auf dem Bild ist zu viel Text – bitte einen Ausschnitt fotografieren"));
    }
    let lines = arrange(pieces);
    let gray = imageops::grayscale(&img);
    let model = Model::load_static_slice(READ)?;
    let mut out = Vec::new();
    for line in lines {
        let words = line.iter().map(|p| read_piece(&model, &cut(&gray, p))).collect::<Result<Vec<_>>>()?;
        let text = words.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
        if !text.is_empty() {
            out.push(text);
        }
    }
    Ok(out)
}

fn find(img: &RgbImage) -> Result<Vec<Piece>> {
    let (w, h) = (img.width() as f32, img.height() as f32);
    let k = (FIND_SIDE / w.max(h)).min(1.0);
    let fit = |v: f32| ((v * k / 32.0).round() as u32 * 32).max(32);
    let small = imageops::resize(img, fit(w), fit(h), imageops::FilterType::Triangle);
    let (sw, sh) = (small.width() as usize, small.height() as usize);
    // Farben in der Reihenfolge Blau, Grün, Rot
    let norm = [(0.485, 0.229), (0.456, 0.224), (0.406, 0.225)];
    let input = NdTensor::<f32, 4>::from_fn([1, 3, sh, sw], |[_, c, y, x]| {
        (small.get_pixel(x as u32, y as u32)[2 - c] as f32 / 255.0 - norm[c].0) / norm[c].1
    });
    let out: NdTensor<f32, 4> = Model::load_static_slice(FIND)?.run_one(input.view().into(), None)?.try_into()?;
    let map: Vec<f32> = out.iter().copied().collect();
    if map.len() != sw * sh {
        return Err(anyhow!("Unerwartete Antwort der Zeilensuche"));
    }
    let (fx, fy) = (w / sw as f32, h / sh as f32);
    Ok(pieces(&map, sw)
        .into_iter()
        .map(|p| Piece { x: p.x * fx, y: p.y * fy, len: p.len * fx, height: p.height * fy, angle: p.angle })
        .collect())
}

/// Zusammenhängende Flächen der Karte (Wahrscheinlichkeit für Text je Bildpunkt)
fn pieces(map: &[f32], w: usize) -> Vec<Piece> {
    let h = map.len() / w;
    let mut seen = vec![false; map.len()];
    let mut out = Vec::new();
    for start in 0..map.len() {
        if seen[start] || map[start] <= 0.3 {
            continue;
        }
        seen[start] = true;
        let mut area = vec![start];
        let mut n = 0;
        while n < area.len() {
            let (x, y) = (area[n] % w, area[n] / w);
            n += 1;
            for ny in y.saturating_sub(1)..=(y + 1).min(h - 1) {
                for nx in x.saturating_sub(1)..=(x + 1).min(w - 1) {
                    let i = ny * w + nx;
                    if !seen[i] && map[i] > 0.3 {
                        seen[i] = true;
                        area.push(i);
                    }
                }
            }
        }
        let score = area.iter().map(|i| map[*i]).sum::<f32>() / area.len() as f32;
        let points: Vec<(f32, f32)> = area.iter().map(|i| ((i % w) as f32, (i / w) as f32)).collect();
        let Some(mut p) = smallest_box(&points) else { continue };
        if score < 0.5 || p.len.min(p.height) < 3.0 {
            continue;
        }
        // Das Modell markiert nur den Kern der Schrift
        let grow = 1.6 * p.len * p.height / (p.len + p.height);
        p.len += grow;
        p.height += grow;
        out.push(p);
    }
    out
}

/// Kleinstes umschließendes Rechteck, höchstens 45° geneigt
fn smallest_box(points: &[(f32, f32)]) -> Option<Piece> {
    let hull = hull(points);
    let mut best: Option<(f32, Piece)> = None;
    for (n, a) in hull.iter().enumerate() {
        let b = hull[(n + 1) % hull.len()];
        let quarter = std::f32::consts::FRAC_PI_2;
        let mut angle = (b.1 - a.1).atan2(b.0 - a.0).rem_euclid(quarter);
        if angle > quarter / 2.0 {
            angle -= quarter;
        }
        let (s, c) = angle.sin_cos();
        let (mut u, mut v) = ((f32::MAX, f32::MIN), (f32::MAX, f32::MIN));
        for (x, y) in &hull {
            let (pu, pv) = (x * c + y * s, y * c - x * s);
            u = (u.0.min(pu), u.1.max(pu));
            v = (v.0.min(pv), v.1.max(pv));
        }
        let (len, height) = (u.1 - u.0, v.1 - v.0);
        if best.as_ref().is_none_or(|b| len * height < b.0) {
            let (mu, mv) = ((u.0 + u.1) / 2.0, (v.0 + v.1) / 2.0);
            best = Some((len * height, Piece { x: mu * c - mv * s, y: mu * s + mv * c, len, height, angle }));
        }
    }
    best.map(|b| b.1)
}

/// Konvexe Hülle (Andrew); leer, wenn alle Punkte auf einer Linie liegen
fn hull(points: &[(f32, f32)]) -> Vec<(f32, f32)> {
    let mut p = points.to_vec();
    p.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let half = |it: &mut dyn Iterator<Item = (f32, f32)>| {
        let mut out: Vec<(f32, f32)> = Vec::new();
        for q in it {
            while let [.., a, b] = out[..] {
                if (b.0 - a.0) * (q.1 - a.1) - (b.1 - a.1) * (q.0 - a.0) > 0.0 {
                    break;
                }
                out.pop();
            }
            out.push(q);
        }
        out.pop();
        out
    };
    let mut out = half(&mut p.iter().copied());
    out.extend(half(&mut p.iter().rev().copied()));
    if out.len() < 3 {
        out.clear();
    }
    out
}

fn median(mut v: Vec<f32>) -> f32 {
    v.sort_by(f32::total_cmp);
    v.get(v.len() / 2).copied().unwrap_or(0.0)
}

/// Textstücke zu Zeilen ordnen, auch wenn das Blatt schief liegt
fn arrange(pieces: Vec<Piece>) -> Vec<Vec<Piece>> {
    let (s, c) = median(pieces.iter().filter(|p| p.len > 3.0 * p.height).map(|p| p.angle).collect()).sin_cos();
    let along = |p: &Piece| p.x * c + p.y * s;
    let down = |p: &Piece| p.y * c - p.x * s;
    let mut sorted = pieces;
    sorted.sort_by(|a, b| down(a).total_cmp(&down(b)));
    let mut lines: Vec<Vec<Piece>> = Vec::new();
    for p in sorted {
        let same = lines.iter_mut().find(|l| {
            let middle = l.iter().map(&down).sum::<f32>() / l.len() as f32;
            (down(&p) - middle).abs() < 0.5 * p.height.min(median(l.iter().map(|x| x.height).collect()))
        });
        match same {
            Some(l) => l.push(p),
            None => lines.push(vec![p]),
        }
    }
    for l in &mut lines {
        l.sort_by(|a, b| along(a).total_cmp(&along(b)));
    }
    lines
}

/// Textstück gerade ausschneiden
fn cut(img: &GrayImage, p: &Piece) -> GrayImage {
    let (s, c) = p.angle.sin_cos();
    let at = |x: i64, y: i64| img.get_pixel(x.clamp(0, img.width() as i64 - 1) as u32, y.clamp(0, img.height() as i64 - 1) as u32)[0] as f32;
    GrayImage::from_fn(p.len.round().max(2.0) as u32, p.height.round().max(2.0) as u32, |u, v| {
        let (du, dv) = (u as f32 - p.len / 2.0, v as f32 - p.height / 2.0);
        let (x, y) = (p.x + du * c - dv * s, p.y + du * s + dv * c);
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let (x0, y0) = (x0 as i64, y0 as i64);
        let top = at(x0, y0) * (1.0 - fx) + at(x0 + 1, y0) * fx;
        let bottom = at(x0, y0 + 1) * (1.0 - fx) + at(x0 + 1, y0 + 1) * fx;
        image::Luma([(top * (1.0 - fy) + bottom * fy).round() as u8])
    })
}

fn read_piece(model: &Model, img: &GrayImage) -> Result<String> {
    let w = (img.width() as f32 * READ_HEIGHT as f32 / img.height() as f32).round() as u32 / 4 * 4;
    let img = imageops::resize(img, w.clamp(4, READ_WIDTH), READ_HEIGHT, imageops::FilterType::Triangle);
    let input = NdTensor::<f32, 4>::from_fn([1, 1, img.height() as usize, img.width() as usize], |[_, _, y, x]| {
        img.get_pixel(x as u32, y as u32)[0] as f32 / 255.0
    });
    let out: NdTensor<f32, 3> = model.run_one(input.view().into(), None)?.try_into()?;
    let best = (0..out.size(1)).map(|t| {
        let step: Vec<f32> = (0..out.size(2)).map(|n| out[[0, t, n]]).collect();
        step.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).map_or(0, |m| m.0)
    });
    Ok(decode(best))
}

/// Je Schritt ein Zeichen: Wiederholtes zählt einmal, 0 trennt
fn decode(steps: impl Iterator<Item = usize>) -> String {
    let alphabet: Vec<char> = ALPHABET.chars().collect();
    let mut last = 0;
    let mut out = String::new();
    for n in steps {
        if n != last && n > 0 {
            out.extend(alphabet.get(n - 1));
        }
        last = n;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters() {
        assert_eq!(ALPHABET.chars().count(), 111);
        assert_eq!(decode([0, 8, 8, 0, 5, 5, 21, 0, 21, 0].into_iter()), "heuu");
    }

    #[test]
    fn tilted_lines() {
        // Zwei schiefe Balken; jeder steigt um 1 auf 10
        let (w, h) = (200usize, 120usize);
        let mut map = vec![0.0; w * h];
        for x in 20..180 {
            for y in 0..8 {
                map[(30 + x / 10 + y) * w + x] = 0.9;
                map[(70 + x / 10 + y) * w + x] = 0.9;
            }
        }
        let found = pieces(&map, w);
        assert_eq!(found.len(), 2);
        assert!((found[0].angle - 0.1).abs() < 0.03 && found[0].len > 160.0 && found[0].height < 25.0, "{found:?}");
        // Links und rechts auf derselben schiefen Zeile gehört zusammen, auch wenn rechts tiefer liegt als links darunter
        let p = |x: f32, line: f32, len| Piece { x, y: line + x * 0.1, len, height: 20.0, angle: 0.1 };
        let lines = arrange(vec![p(500.0, 0.0, 200.0), p(100.0, 40.0, 200.0), p(100.0, 0.0, 200.0), p(500.0, 40.0, 30.0)]);
        assert_eq!(lines.iter().map(|l| l.iter().map(|p| p.x).collect::<Vec<_>>()).collect::<Vec<_>>(), [[100.0, 500.0], [100.0, 500.0]]);
    }

    #[test]
    fn real_handwriting() {
        let lines = read(include_bytes!("../models/beispiel.jpg")).unwrap();
        assert!(lines.iter().any(|l| l.contains("Geländewagen")), "{lines:?}");
        assert!(read(b"\xff\xd8\xff\xe0 kaputt").is_err());
    }
}
